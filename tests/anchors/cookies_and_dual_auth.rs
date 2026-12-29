//! Integration tests for issue #232: cookie parameters, cookie-based `api_key`
//! security (`in: cookie`), `Set-Cookie` response headers, and dual-auth / OR
//! security requirements across Go and Blood.

use std::fs;
use std::path::Path;
use std::process::Command;

use nasca::core::citation::SourceKind;
use nasca::core::discovery::Method;
use nasca::core::discovery::Transport;
use nasca::core::evidence::ElementKind;
use nasca::core::fingerprint::{diff_fingerprints, fingerprint};
use nasca::core::fragment::{
    ApiKeyLocation, Citation, ParameterLocation, ResponseDraft, RouteFragment, SecurityDraft,
};
use nasca::io::citation_reader::{
    AnchorRules, AnchorTarget, CitationReader, ElementRequest, anchor_language,
    anchor_text_for_span,
};
use nasca::io::openapi_emit::{EmitInput, emit};

fn matches_span(ext: &str, kind: ElementKind, target: &AnchorTarget, text: &str) -> bool {
    let path = Path::new("a").with_extension(ext);
    let end = text.lines().count().max(1) as u32;
    let stripped = anchor_text_for_span(&path, text, 1, end);
    AnchorRules::empty().matches_in(kind, target, &stripped, anchor_language(&path))
}

fn verify_in_repo(
    root: &Path,
    file: &str,
    start_line: u32,
    end_line: u32,
    snippet: &str,
    kind: ElementKind,
    target: AnchorTarget,
) -> bool {
    let reader = CitationReader::new(root).expect("citation reader");
    let req = ElementRequest::new(
        "test",
        kind,
        "/test",
        SourceKind::LlmDraft,
        Citation {
            file: file.to_owned(),
            start_line,
            end_line,
            snippet: snippet.to_owned(),
        },
        target,
    );
    reader
        .verify_element_citation(&req, &AnchorRules::empty())
        .is_kept()
}

fn run_nasca(cwd: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_nasca"))
        .current_dir(cwd)
        .env("GIT_CEILING_DIRECTORIES", cwd)
        .args(args)
        .output()
        .expect("run nasca")
}

// ---------------------------------------------------------------------------
// 1. Go & Blood cookie readers (ParameterLocation::Cookie + ApiKeyCookie)
// ---------------------------------------------------------------------------

#[test]
fn go_cookie_readers_anchor_param_and_api_key_cookie() {
    let cases = [
        r#"c, err := r.Cookie("identity_session")"#,
        r#"c, err := req.Cookie("identity_session")"#,
        r#"c, err := request.Cookie("identity_session")"#,
        r#"c, err := c.Request.Cookie("identity_session")"#,
        r#"c, err := ctx.Request().Cookie("identity_session")"#,
    ];

    for text in cases {
        assert!(
            matches_span(
                "go",
                ElementKind::Param,
                &AnchorTarget::parameter("identity_session", ParameterLocation::Cookie),
                text,
            ),
            "expected Cookie param match in:\n{text}"
        );
        assert!(
            matches_span(
                "go",
                ElementKind::Security,
                &AnchorTarget::api_key_cookie("identity_session"),
                text,
            ),
            "expected ApiKeyCookie match in:\n{text}"
        );
        // Cookie names are case-sensitive.
        assert!(
            !matches_span(
                "go",
                ElementKind::Security,
                &AnchorTarget::api_key_cookie("IDENTITY_SESSION"),
                text,
            ),
            "cookie match must be case-sensitive in:\n{text}"
        );
        // Never leak into header ApiKey.
        assert!(
            !matches_span(
                "go",
                ElementKind::Security,
                &AnchorTarget::api_key("identity_session"),
                text,
            ),
            "cookie reader must not anchor header ApiKey in:\n{text}"
        );
    }
}

#[test]
fn go_cookie_resolves_cross_file_const_var_default_and_sibling_bindings() {
    let repo = tempfile::tempdir().expect("tempdir");
    let root = repo.path();
    fs::create_dir_all(root.join("pkg/cookies")).expect("mkdir cookies");
    fs::create_dir_all(root.join("identity")).expect("mkdir identity");

    fs::write(
        root.join("pkg/cookies/names.go"),
        "package cookies\n\nconst DefaultSessionCookie = \"identity_session\"\n",
    )
    .expect("write names.go");
    fs::write(
        root.join("identity/config.go"),
        "package identity\n\nimport \"example.com/app/pkg/cookies\"\n\nvar defaultCookieName = cookies.DefaultSessionCookie\n",
    )
    .expect("write config.go");
    fs::write(
        root.join("identity/identity.go"),
        concat!(
            "package identity\n\n",
            "import \"net/http\"\n\n",
            "type Config struct { CookieName string }\n",
            "type Service struct { cookieName string }\n\n",
            "func New(cfg Config) *Service {\n",
            "\tcookieName := cfg.CookieName\n",
            "\tif cookieName == \"\" {\n",
            "\t\tcookieName = defaultCookieName\n",
            "\t}\n",
            "\treturn &Service{cookieName: cookieName}\n",
            "}\n\n",
            "func (s *Service) readSession(r *http.Request) (*http.Cookie, error) {\n",
            "\treturn r.Cookie(s.cookieName)\n",
            "}\n",
        ),
    )
    .expect("write identity.go");

    assert!(verify_in_repo(
        root,
        "identity/identity.go",
        17,
        17,
        "\treturn r.Cookie(s.cookieName)",
        ElementKind::Security,
        AnchorTarget::api_key_cookie("identity_session"),
    ));
    assert!(verify_in_repo(
        root,
        "identity/identity.go",
        17,
        17,
        "\treturn r.Cookie(s.cookieName)",
        ElementKind::Param,
        AnchorTarget::parameter("identity_session", ParameterLocation::Cookie),
    ));
    // Wrong cookie name fails closed.
    assert!(!verify_in_repo(
        root,
        "identity/identity.go",
        17,
        17,
        "\treturn r.Cookie(s.cookieName)",
        ElementKind::Security,
        AnchorTarget::api_key_cookie("other_session"),
    ));
}

#[test]
fn blood_cookie_str_nested_paren_and_cross_file_bindings() {
    // Direct literal with nested-paren receiver `req.wire()`.
    for call in [
        r#"let tok = http.cookie_str_opt(req.wire(), req.rx, "identity_session")"#,
        r#"let tok = http.cookie_str(req.wire(), req.rx, "identity_session")"#,
    ] {
        assert!(
            matches_span(
                "blood",
                ElementKind::Param,
                &AnchorTarget::parameter("identity_session", ParameterLocation::Cookie),
                call,
            ),
            "expected Cookie param match in:\n{call}"
        );
        assert!(
            matches_span(
                "blood",
                ElementKind::Security,
                &AnchorTarget::api_key_cookie("identity_session"),
                call,
            ),
            "expected ApiKeyCookie match in:\n{call}"
        );
        assert!(
            !matches_span(
                "blood",
                ElementKind::Security,
                &AnchorTarget::api_key("identity_session"),
                call,
            ),
            "Blood cookie reader must not anchor header ApiKey in:\n{call}"
        );
    }

    // Cross-file const + field default + New() fallback + getter.
    let repo = tempfile::tempdir().expect("tempdir");
    let root = repo.path();
    fs::create_dir_all(root.join("pkg/identity/http")).expect("mkdir blood identity");
    fs::write(
        root.join("pkg/identity/identity.blood"),
        concat!(
            "namespace keel.identity\n\n",
            "pub const DEFAULT_COOKIE_NAME: str = \"identity_session\"\n\n",
            "pub struct Config {\n",
            "    pub cookie_name: str = DEFAULT_COOKIE_NAME,\n",
            "}\n\n",
            "pub fn Identity.new(config: Config) -> Identity {\n",
            "    let cookie_name = if config.cookie_name.is_empty() { DEFAULT_COOKIE_NAME.clone() } else { config.cookie_name.clone() }\n",
            "    Identity { cookie_name }\n",
            "}\n\n",
            "pub fn Identity.cookie_name(id: Identity) -> str {\n",
            "    id.cookie_name.clone()\n",
            "}\n",
        ),
    )
    .expect("write identity.blood");
    fs::write(
        root.join("pkg/identity/http/identity_http.blood"),
        concat!(
            "namespace keel.identity.http\n\n",
            "pub fn read_session(req: http.Request, id: keel.identity.Identity) -> Option<str> {\n",
            "    let cookie_name = id.cookie_name()\n",
            "    http.cookie_str_opt(req.wire(), req.rx, cookie_name)\n",
            "}\n",
            "pub fn read_session_req(req: http.Request, cookie_name: str) -> str {\n",
            "    http.cookie_str(req.wire(), req.rx, cookie_name)\n",
            "}\n",
        ),
    )
    .expect("write identity_http.blood");

    assert!(verify_in_repo(
        root,
        "pkg/identity/http/identity_http.blood",
        4,
        5,
        "    let cookie_name = id.cookie_name()\n    http.cookie_str_opt(req.wire(), req.rx, cookie_name)",
        ElementKind::Security,
        AnchorTarget::api_key_cookie("identity_session"),
    ));
    assert!(verify_in_repo(
        root,
        "pkg/identity/http/identity_http.blood",
        4,
        5,
        "    let cookie_name = id.cookie_name()\n    http.cookie_str_opt(req.wire(), req.rx, cookie_name)",
        ElementKind::Param,
        AnchorTarget::parameter("identity_session", ParameterLocation::Cookie),
    ));
    assert!(verify_in_repo(
        root,
        "pkg/identity/http/identity_http.blood",
        8,
        8,
        "    http.cookie_str(req.wire(), req.rx, cookie_name)",
        ElementKind::Security,
        AnchorTarget::api_key_cookie("identity_session"),
    ));
    // Wrong cookie name fails closed.
    assert!(!verify_in_repo(
        root,
        "pkg/identity/http/identity_http.blood",
        4,
        5,
        "    let cookie_name = id.cookie_name()\n    http.cookie_str_opt(req.wire(), req.rx, cookie_name)",
        ElementKind::Security,
        AnchorTarget::api_key_cookie("wrong_session"),
    ));
}

// ---------------------------------------------------------------------------
// 2. Go http.SetCookie & Blood Set-Cookie response headers + anti-spoofing
// ---------------------------------------------------------------------------

#[test]
fn go_and_blood_set_cookie_anchor_only_response_header_set() {
    let go_positives = [
        r#"http.SetCookie(w, &http.Cookie{ Name: "identity_session", Value: tok, HttpOnly: true })"#,
        "http.SetCookie(rw, &http.Cookie{\n\tName: cookieName,\n\tValue: tok,\n})",
        "http.\n\tSetCookie(w, cookie)",
        r#"http.SetCookie(w, cookie)"#,
    ];
    for text in go_positives {
        for hdr in ["Set-Cookie", "set-cookie", "SET-COOKIE"] {
            assert!(
                matches_span(
                    "go",
                    ElementKind::Header,
                    &AnchorTarget::identifier(hdr),
                    text
                ),
                "expected Go http.SetCookie to anchor Header({hdr}) in:\n{text}"
            );
        }
        // Must NEVER anchor other headers, Cookie param, ApiKey, or ApiKeyCookie.
        // (`http.SetCookie(w, &http.Cookie{...})` contains the Go type identifier
        // `Cookie`; verify `Cookie` is rejected for `http.SetCookie(w, cookie)` below.)
        for other in ["X-Other", "Set-Cookie2"] {
            assert!(
                !matches_span(
                    "go",
                    ElementKind::Header,
                    &AnchorTarget::identifier(other),
                    text,
                ),
                "Go http.SetCookie must not anchor Header({other}) in:\n{text}"
            );
        }
        assert!(!matches_span(
            "go",
            ElementKind::Security,
            &AnchorTarget::api_key("Set-Cookie"),
            text,
        ));
        assert!(!matches_span(
            "go",
            ElementKind::Security,
            &AnchorTarget::api_key_cookie("identity_session"),
            text,
        ));
        assert!(!matches_span(
            "go",
            ElementKind::Param,
            &AnchorTarget::parameter("identity_session", ParameterLocation::Cookie),
            text,
        ));
    }
    assert!(!matches_span(
        "go",
        ElementKind::Header,
        &AnchorTarget::identifier("Cookie"),
        r#"http.SetCookie(w, cookie)"#,
    ));

    let blood_positives = [
        r#"resp.with_header("Set-Cookie", cookie_val)"#,
        r#"Header { name: "Set-Cookie", value: cookie_val }"#,
        r#"Header { value: cookie_val, name: "set-cookie" }"#,
    ];
    for text in blood_positives {
        assert!(
            matches_span(
                "blood",
                ElementKind::Header,
                &AnchorTarget::identifier("Set-Cookie"),
                text,
            ),
            "expected Blood Set-Cookie to anchor Header in:\n{text}"
        );
        assert!(!matches_span(
            "blood",
            ElementKind::Security,
            &AnchorTarget::api_key("Set-Cookie"),
            text,
        ));
        assert!(!matches_span(
            "blood",
            ElementKind::Security,
            &AnchorTarget::api_key_cookie("Set-Cookie"),
            text,
        ));
    }
}

#[test]
fn negative_anti_spoofing_for_cookies_and_set_cookie() {
    let go_spoofs = [
        r#"// http.SetCookie(w, &http.Cookie{ Name: "s", Value: "v" })"#,
        r#"log.Println("http.SetCookie(w, &http.Cookie{})")"#,
        r#"custom.SetCookie(w, c)"#,
        r#"pkg.http.SetCookie(w, c)"#,
        "pkg.\nhttp.SetCookie(w, c)",
        "http.SetCookie\n(w, c)",
        r#"http.SetCookie(w)"#,
        r#"http.SetCookie(w, )"#,
    ];
    for text in go_spoofs {
        assert!(
            !matches_span(
                "go",
                ElementKind::Header,
                &AnchorTarget::identifier("Set-Cookie"),
                text,
            ),
            "spoofed Go Set-Cookie must be rejected:\n{text}"
        );
    }

    let cookie_spoofs = [
        ("go", r#"// r.Cookie("identity_session")"#),
        ("go", r#"log.Println("r.Cookie(\"identity_session\")")"#),
        ("go", r#"jar.Cookie("identity_session")"#),
        ("go", r#"resp.req.Cookie("identity_session")"#),
        ("go", r#"resp.Request.Cookie("identity_session")"#),
        ("go", r#"r.Header.Get("identity_session")"#),
        (
            "blood",
            r#"// http.cookie_str_opt(req.wire(), req.rx, "identity_session")"#,
        ),
        (
            "blood",
            r#"log("http.cookie_str_opt(req.wire(), req.rx, \"identity_session\")")"#,
        ),
        (
            "blood",
            r#"http.cookie_str_opt(resp.wire(), resp.rx, "identity_session")"#,
        ),
        (
            "blood",
            r#"http.header_str_opt(req.wire(), req.rx, "identity_session")"#,
        ),
    ];
    for (ext, text) in cookie_spoofs {
        assert!(
            !matches_span(
                ext,
                ElementKind::Security,
                &AnchorTarget::api_key_cookie("identity_session"),
                text,
            ),
            "spoofed {ext} cookie must be rejected for ApiKeyCookie:\n{text}"
        );
    }
}

// ---------------------------------------------------------------------------
// 3. OpenAPI emission, dual-auth OR, standalone verify, fingerprint, port gate
// ---------------------------------------------------------------------------

#[test]
fn emit_cookie_api_key_and_dual_auth_or_security_schemes() {
    let cite = Citation {
        file: "gate/gate.go".to_owned(),
        start_line: 10,
        end_line: 10,
        snippet: "r.Cookie(cookieName)".to_owned(),
    };
    let make_route = |alts: Vec<SecurityDraft>| RouteFragment {
        task_id: "route:GET /me".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/me".to_owned(),
        transport: Transport::Http,
        operation_citation: cite.clone(),
        handler_citation: cite.clone(),
        summary: None,
        description: None,
        security: None,
        security_alternatives: alts,
        parameters: Vec::new(),
        request_body: None,
        responses: [(
            "200".to_owned(),
            ResponseDraft {
                content_type: None,
                schema_ref: None,
                properties: Default::default(),
                items: None,
                headers: Default::default(),
                citation: cite.clone(),
                description: None,
                sse: None,
            },
        )]
        .into_iter()
        .collect(),
    };

    let cookie_sec = SecurityDraft {
        scheme: "api_key".to_owned(),
        name: "sessionCookie".to_owned(),
        location: Some(ApiKeyLocation::Cookie),
        header_name: None,
        cookie_name: Some("identity_session".to_owned()),
        citation: cite.clone(),
    };
    let bearer_sec = SecurityDraft {
        scheme: "bearer".to_owned(),
        name: "bearerAuth".to_owned(),
        location: None,
        header_name: None,
        cookie_name: None,
        citation: cite.clone(),
    };

    let out_ab = emit(&EmitInput::new(
        &[],
        &[make_route(vec![cookie_sec.clone(), bearer_sec.clone()])],
        &[],
    ))
    .expect("emit ab");
    let out_ba = emit(&EmitInput::new(
        &[],
        &[make_route(vec![bearer_sec, cookie_sec])],
        &[],
    ))
    .expect("emit ba");

    let spec_ab: serde_json::Value = serde_yaml_ng::from_str(&out_ab.yaml).expect("parse yaml ab");
    let spec_ba: serde_json::Value = serde_yaml_ng::from_str(&out_ba.yaml).expect("parse yaml ba");

    assert_eq!(
        spec_ab["components"]["securitySchemes"]["sessionCookie"],
        serde_json::json!({
            "type": "apiKey",
            "in": "cookie",
            "name": "identity_session"
        })
    );
    assert_eq!(
        spec_ab["paths"]["/me"]["get"]["security"],
        serde_json::json!([{ "sessionCookie": [] }, { "bearerAuth": [] }])
    );

    let ev_ab: serde_json::Value = serde_json::from_str(&out_ab.evidence_json).expect("evidence");
    assert!(
        ev_ab["elements"]
            .get("/paths/GET ~1me/security/0")
            .is_some()
    );
    assert!(
        ev_ab["elements"]
            .get("/paths/GET ~1me/security/1")
            .is_some()
    );
    assert!(ev_ab["elements"].get("/paths/GET ~1me/security").is_none());

    // Fingerprint is permutation-invariant over OR security alternatives.
    let fp_ab = fingerprint(&spec_ab);
    let fp_ba = fingerprint(&spec_ba);
    assert_eq!(fp_ab, fp_ba);
    assert!(diff_fingerprints(&fp_ab, &fp_ba).is_empty());

    // Changing cookie -> header in components.securitySchemes produces a delta.
    let mut spec_hdr = spec_ab.clone();
    spec_hdr["components"]["securitySchemes"]["sessionCookie"]["in"] = serde_json::json!("header");
    let fp_hdr = fingerprint(&spec_hdr);
    assert_ne!(fp_ab, fp_hdr);
    assert!(diff_fingerprints(&fp_ab, &fp_hdr).iter().any(|delta| {
        delta.kind == "security_scheme_changed"
            && delta.pointer == "/components/securitySchemes/sessionCookie"
    }));
}

#[test]
fn keel_identity_and_gate_end_to_end_verify_and_port_gate() {
    // Go Keel-shaped repo: identity (cookie OR bearer + Set-Cookie) and gate (X-Passcode OR passcode cookie).
    let go_repo = tempfile::tempdir().expect("go tempdir");
    fs::create_dir_all(go_repo.path().join("identity")).expect("mkdir go identity");
    fs::create_dir_all(go_repo.path().join("gate")).expect("mkdir go gate");
    fs::write(
        go_repo.path().join("identity/identity.go"),
        concat!(
            "package identity\n",
            "import \"net/http\"\n",
            "const defaultCookieName = \"identity_session\"\n",
            "func issue(w http.ResponseWriter, tok string) {\n",
            "\thttp.SetCookie(w, &http.Cookie{ Name: defaultCookieName, Value: tok, HttpOnly: true })\n",
            "}\n",
            "func read(r *http.Request) (*http.Cookie, error) {\n",
            "\treturn r.Cookie(defaultCookieName)\n",
            "}\n",
            "func readBearer(r *http.Request) string {\n",
            "\treturn r.Header.Get(\"Authorization\")\n",
            "}\n",
            "func register(mux *http.ServeMux) {\n",
            "\tmux.HandleFunc(\"GET /me\", func(w http.ResponseWriter, r *http.Request) { w.WriteHeader(200) })\n",
            "}\n",
        ),
    )
    .expect("write go identity.go");
    fs::write(
        go_repo.path().join("gate/gate.go"),
        concat!(
            "package gate\n",
            "import \"net/http\"\n",
            "const defaultPasscodeHeader = \"X-Passcode\"\n",
            "const defaultPasscodeCookie = \"passcode\"\n",
            "func checkHeader(r *http.Request) bool {\n",
            "\treturn matches(r.Header.Get(defaultPasscodeHeader))\n",
            "}\n",
            "func checkCookie(r *http.Request) bool {\n",
            "\t_, err := r.Cookie(defaultPasscodeCookie)\n",
            "\treturn err == nil\n",
            "}\n",
            "func register(mux *http.ServeMux) {\n",
            "\tmux.HandleFunc(\"POST /jobs\", func(w http.ResponseWriter, r *http.Request) { w.WriteHeader(202) })\n",
            "}\n",
        ),
    )
    .expect("write go gate.go");

    // Blood Keel-shaped repo mirroring identical OpenAPI contract.
    let blood_repo = tempfile::tempdir().expect("blood tempdir");
    fs::create_dir_all(blood_repo.path().join("pkg/identity")).expect("mkdir blood identity");
    fs::create_dir_all(blood_repo.path().join("pkg/gate")).expect("mkdir blood gate");
    fs::write(
        blood_repo.path().join("pkg/identity/identity.blood"),
        concat!(
            "namespace keel.identity\n",
            "pub const DEFAULT_COOKIE_NAME: str = \"identity_session\"\n",
            "pub fn issue_header() -> Header {\n",
            "    Header { name: \"Set-Cookie\", value: \"identity_session=tok\" }\n",
            "}\n",
            "pub fn read_cookie(req: http.Request) -> Option<str> {\n",
            "    http.cookie_str_opt(req.wire(), req.rx, DEFAULT_COOKIE_NAME)\n",
            "}\n",
            "pub fn read_bearer(req: http.Request) -> Option<str> {\n",
            "    req.header(\"Authorization\")\n",
            "}\n",
            "@derive(http.Api)\n",
            "pub service IdentityApi {\n",
            "    @http.get(path: \"/me\", status: 200)\n",
            "    fn me() -> http.Response\n",
            "}\n",
        ),
    )
    .expect("write blood identity.blood");
    fs::write(
        blood_repo.path().join("pkg/gate/gate.blood"),
        concat!(
            "namespace keel.gate\n",
            "pub const DEFAULT_PASSCODE_HEADER: str = \"X-Passcode\"\n",
            "pub const DEFAULT_PASSCODE_COOKIE: str = \"passcode\"\n",
            "pub fn check_header(req: http.Request) -> Option<str> {\n",
            "    req.header(DEFAULT_PASSCODE_HEADER)\n",
            "}\n",
            "pub fn check_cookie(req: http.Request) -> Option<str> {\n",
            "    http.cookie_str_opt(req.wire(), req.rx, DEFAULT_PASSCODE_COOKIE)\n",
            "}\n",
            "@derive(http.Api)\n",
            "pub service GateApi {\n",
            "    @http.post(path: \"/jobs\", status: 202)\n",
            "    fn create() -> http.Response\n",
            "}\n",
        ),
    )
    .expect("write blood gate.blood");

    let spec_yaml = |me_sec: &str, jobs_sec: &str| {
        format!(
            r#"openapi: 3.1.0
info:
  title: Keel
  version: "0.1.0"
paths:
  /me:
    get:
      security:
{me_sec}
      responses:
        "200":
          description: OK
          headers:
            Set-Cookie:
              schema:
                type: string
  /jobs:
    post:
      security:
{jobs_sec}
      responses:
        "202":
          description: Accepted
components:
  securitySchemes:
    sessionCookie:
      type: apiKey
      in: cookie
      name: identity_session
    bearerAuth:
      type: apiKey
      in: header
      name: Authorization
    passcodeHeader:
      type: apiKey
      in: header
      name: X-Passcode
    passcodeCookie:
      type: apiKey
      in: cookie
      name: passcode
"#
        )
    };

    fs::write(
        go_repo.path().join("openapi.yaml"),
        spec_yaml(
            "        - sessionCookie: []\n        - bearerAuth: []",
            "        - passcodeHeader: []\n        - passcodeCookie: []",
        ),
    )
    .expect("write go spec");
    // Deliberately reverse OR order on Blood side to prove permutation invariance!
    fs::write(
        blood_repo.path().join("openapi.yaml"),
        spec_yaml(
            "        - bearerAuth: []\n        - sessionCookie: []",
            "        - passcodeCookie: []\n        - passcodeHeader: []",
        ),
    )
    .expect("write blood spec");

    let go_ev = serde_json::json!({
        "$schema": nasca::io::openapi_emit::EVIDENCE_SCHEMA_URL,
        "openapi": "3.1.0",
        "format_version": "1.0",
        "elements": {
            "/paths/GET ~1me": { "evidence": "static", "citation": { "file": "identity/identity.go", "start_line": 14, "end_line": 14 } },
            "/paths/GET ~1me/responses/200": { "evidence": "static", "citation": { "file": "identity/identity.go", "start_line": 14, "end_line": 14 } },
            "/paths/GET ~1me/responses/200/headers/Set-Cookie": { "evidence": "cited", "citation": { "file": "identity/identity.go", "start_line": 5, "end_line": 5 } },
            "/paths/GET ~1me/security/0": { "evidence": "cited", "citation": { "file": "identity/identity.go", "start_line": 8, "end_line": 8 } },
            "/paths/GET ~1me/security/1": { "evidence": "cited", "citation": { "file": "identity/identity.go", "start_line": 11, "end_line": 11 } },
            "/paths/POST ~1jobs": { "evidence": "static", "citation": { "file": "gate/gate.go", "start_line": 13, "end_line": 13 } },
            "/paths/POST ~1jobs/responses/202": { "evidence": "static", "citation": { "file": "gate/gate.go", "start_line": 13, "end_line": 13 } },
            "/paths/POST ~1jobs/security/0": { "evidence": "cited", "citation": { "file": "gate/gate.go", "start_line": 6, "end_line": 6 } },
            "/paths/POST ~1jobs/security/1": { "evidence": "cited", "citation": { "file": "gate/gate.go", "start_line": 9, "end_line": 9 } },
            "/components/securitySchemes/sessionCookie": { "evidence": "cited", "citation": { "file": "identity/identity.go", "start_line": 8, "end_line": 8 } },
            "/components/securitySchemes/bearerAuth": { "evidence": "cited", "citation": { "file": "identity/identity.go", "start_line": 11, "end_line": 11 } },
            "/components/securitySchemes/passcodeHeader": { "evidence": "cited", "citation": { "file": "gate/gate.go", "start_line": 6, "end_line": 6 } },
            "/components/securitySchemes/passcodeCookie": { "evidence": "cited", "citation": { "file": "gate/gate.go", "start_line": 9, "end_line": 9 } }
        }
    });
    fs::write(
        go_repo.path().join("evidence.json"),
        serde_json::to_string_pretty(&go_ev).expect("go ev json"),
    )
    .expect("write go ev");

    let blood_ev = serde_json::json!({
        "$schema": nasca::io::openapi_emit::EVIDENCE_SCHEMA_URL,
        "openapi": "3.1.0",
        "format_version": "1.0",
        "elements": {
            "/paths/GET ~1me": { "evidence": "static", "citation": { "file": "pkg/identity/identity.blood", "start_line": 14, "end_line": 14 } },
            "/paths/GET ~1me/responses/200": { "evidence": "static", "citation": { "file": "pkg/identity/identity.blood", "start_line": 14, "end_line": 14 } },
            "/paths/GET ~1me/responses/200/headers/Set-Cookie": { "evidence": "cited", "citation": { "file": "pkg/identity/identity.blood", "start_line": 4, "end_line": 4 } },
            "/paths/GET ~1me/security/0": { "evidence": "cited", "citation": { "file": "pkg/identity/identity.blood", "start_line": 10, "end_line": 10 } },
            "/paths/GET ~1me/security/1": { "evidence": "cited", "citation": { "file": "pkg/identity/identity.blood", "start_line": 7, "end_line": 7 } },
            "/paths/POST ~1jobs": { "evidence": "static", "citation": { "file": "pkg/gate/gate.blood", "start_line": 12, "end_line": 12 } },
            "/paths/POST ~1jobs/responses/202": { "evidence": "static", "citation": { "file": "pkg/gate/gate.blood", "start_line": 12, "end_line": 12 } },
            "/paths/POST ~1jobs/security/0": { "evidence": "cited", "citation": { "file": "pkg/gate/gate.blood", "start_line": 8, "end_line": 8 } },
            "/paths/POST ~1jobs/security/1": { "evidence": "cited", "citation": { "file": "pkg/gate/gate.blood", "start_line": 5, "end_line": 5 } },
            "/components/securitySchemes/sessionCookie": { "evidence": "cited", "citation": { "file": "pkg/identity/identity.blood", "start_line": 7, "end_line": 7 } },
            "/components/securitySchemes/bearerAuth": { "evidence": "cited", "citation": { "file": "pkg/identity/identity.blood", "start_line": 10, "end_line": 10 } },
            "/components/securitySchemes/passcodeHeader": { "evidence": "cited", "citation": { "file": "pkg/gate/gate.blood", "start_line": 5, "end_line": 5 } },
            "/components/securitySchemes/passcodeCookie": { "evidence": "cited", "citation": { "file": "pkg/gate/gate.blood", "start_line": 8, "end_line": 8 } }
        }
    });
    fs::write(
        blood_repo.path().join("evidence.json"),
        serde_json::to_string_pretty(&blood_ev).expect("blood ev json"),
    )
    .expect("write blood ev");

    for (name, repo) in [("go", go_repo.path()), ("blood", blood_repo.path())] {
        let out = run_nasca(
            repo,
            &[
                "verify",
                "--spec",
                "openapi.yaml",
                "--evidence",
                "evidence.json",
                "--strict",
                "--json",
            ],
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "{name} verify failed:\nstdout: {stdout}\nstderr: {stderr}"
        );
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("verify json");
        assert!(
            json["stale"].as_array().expect("stale").is_empty(),
            "{name} stale: {stdout}"
        );
    }

    // `nasca changes --profile port --port-source` passes with reordered OR security!
    let spec_a = go_repo.path().join("openapi.yaml").display().to_string();
    let spec_b = blood_repo.path().join("openapi.yaml").display().to_string();
    let port_src = blood_repo.path().display().to_string();
    let port_out = run_nasca(
        go_repo.path(),
        &[
            "changes",
            "--profile",
            "port",
            "--spec-a",
            &spec_a,
            "--spec-b",
            &spec_b,
            "--port-source",
            &port_src,
            "--json",
        ],
    );
    let port_stdout = String::from_utf8_lossy(&port_out.stdout);
    let port_stderr = String::from_utf8_lossy(&port_out.stderr);
    assert!(
        port_out.status.success(),
        "port gate failed:\nstdout: {port_stdout}\nstderr: {port_stderr}"
    );
    let port_json: serde_json::Value = serde_json::from_str(&port_stdout).expect("port json");
    assert_eq!(
        port_json["port_gate"]["passed"],
        serde_json::json!(true),
        "port gate did not pass: {port_stdout}"
    );
    assert_eq!(
        port_json["port_gate"]["evidence_stale"],
        serde_json::json!(0),
        "port gate reported stale evidence: {port_stdout}"
    );
    assert_eq!(
        port_json["port_gate"]["evidence_uncovered"],
        serde_json::json!(0),
        "port gate reported uncovered evidence: {port_stdout}"
    );
    assert_eq!(
        port_json["sides"]["to"]["evidence_elements"],
        serde_json::json!(13),
        "unexpected evidence element count: {port_stdout}"
    );
}
