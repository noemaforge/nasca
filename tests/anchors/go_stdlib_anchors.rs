//! Integration tests for Go stdlib anchors:
//! - Issue #231: `http.ServeContent` and `http.ServeFile`
//! - Issue #233: `http.Redirect`

use std::fs;
use std::path::Path;
use std::process::Command;

use nasca::adapters::FrameworkAdapter;
use nasca::adapters::go::GoAdapter;
use nasca::core::citation::SourceKind;
use nasca::core::evidence::ElementKind;
use nasca::core::fragment::ParameterLocation;
use nasca::io::citation_reader::{
    AnchorLanguage, AnchorRules, AnchorTarget, Citation, CitationReader, ElementRequest,
    anchor_language, anchor_text_for_span, parameter_anchor_matches_in,
};

fn go_rules() -> AnchorRules<'static> {
    let adapter: &'static GoAdapter = Box::leak(Box::new(GoAdapter));
    AnchorRules::new(
        move |code| adapter.status_symbols(code),
        adapter.implicit_ok_markers(),
    )
}

fn matches_span(
    ext: &str,
    rules: &AnchorRules<'_>,
    kind: ElementKind,
    target: &AnchorTarget,
    text: &str,
) -> bool {
    let path = Path::new("a").with_extension(ext);
    let end = text.lines().count().max(1) as u32;
    let stripped = anchor_text_for_span(&path, text, 1, end);
    rules.matches_in(kind, target, &stripped, anchor_language(&path))
}

fn verify_in_repo(
    root: &Path,
    rules: &AnchorRules<'_>,
    file: &str,
    line: u32,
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
            start_line: line,
            end_line: line,
            snippet: snippet.to_owned(),
        },
        target,
    );
    reader.verify_element_citation(&req, rules).is_kept()
}

fn assert_serve_semantics(call: &str, rules: &AnchorRules<'_>) {
    // Statuses: 200, 206, 304, 416 anchored; unrelated codes rejected.
    for code in [200u16, 206, 304, 416] {
        assert!(
            matches_span(
                "go",
                rules,
                ElementKind::StatusCode,
                &AnchorTarget::status_code(code),
                call,
            ),
            "expected status {code} to anchor in:\n{call}"
        );
    }
    for code in [201u16, 204, 301, 302, 303, 400, 401, 403, 404, 500] {
        assert!(
            !matches_span(
                "go",
                rules,
                ElementKind::StatusCode,
                &AnchorTarget::status_code(code),
                call,
            ),
            "expected status {code} to be REJECTED in:\n{call}"
        );
    }

    // Request headers (ParameterLocation::Header): Range & If-None-Match (case-insensitive).
    for name in [
        "Range",
        "range",
        "RANGE",
        "If-None-Match",
        "if-none-match",
        "IF-NONE-MATCH",
    ] {
        assert!(
            matches_span(
                "go",
                rules,
                ElementKind::Param,
                &AnchorTarget::parameter(name, ParameterLocation::Header),
                call,
            ),
            "expected request header {name} to anchor in:\n{call}"
        );
        // Standalone verify calls `parameter_anchor_matches_in` directly.
        assert!(
            parameter_anchor_matches_in(
                call,
                name,
                ParameterLocation::Header,
                false,
                AnchorLanguage::Go
            ),
            "expected parameter_anchor_matches_in({name}) to match in:\n{call}"
        );
        // Non-header parameter locations must never match.
        for other_loc in [
            ParameterLocation::Query,
            ParameterLocation::Path,
            ParameterLocation::Cookie,
        ] {
            assert!(
                !matches_span(
                    "go",
                    rules,
                    ElementKind::Param,
                    &AnchorTarget::parameter(name, other_loc),
                    call,
                ),
                "expected {other_loc:?} parameter {name} to be REJECTED in:\n{call}"
            );
        }
    }
    for name in [
        "Authorization",
        "X-Passcode",
        "Accept-Ranges",
        "Content-Range",
        "Location",
        "Set-Cookie",
    ] {
        assert!(
            !matches_span(
                "go",
                rules,
                ElementKind::Param,
                &AnchorTarget::parameter(name, ParameterLocation::Header),
                call,
            ),
            "expected request header {name} to be REJECTED in:\n{call}"
        );
    }

    // Response headers (HeaderUse::Set): Accept-Ranges & Content-Range (case-insensitive).
    for name in [
        "Accept-Ranges",
        "accept-ranges",
        "ACCEPT-RANGES",
        "Content-Range",
        "content-range",
        "CONTENT-RANGE",
    ] {
        assert!(
            matches_span(
                "go",
                rules,
                ElementKind::Header,
                &AnchorTarget::identifier(name),
                call,
            ),
            "expected response header {name} to anchor in:\n{call}"
        );
    }
    for name in ["Range", "If-None-Match", "Location", "Set-Cookie"] {
        assert!(
            !matches_span(
                "go",
                rules,
                ElementKind::Header,
                &AnchorTarget::identifier(name),
                call,
            ),
            "expected response header {name} to be REJECTED in:\n{call}"
        );
    }

    // Security / ApiKey must NEVER be anchored by ServeContent/ServeFile.
    for name in [
        "Range",
        "If-None-Match",
        "Authorization",
        "X-Passcode",
        "Accept-Ranges",
        "Content-Range",
        "Location",
    ] {
        assert!(
            !matches_span(
                "go",
                rules,
                ElementKind::Security,
                &AnchorTarget::api_key(name),
                call,
            ),
            "expected ApiKey({name}) to be REJECTED in:\n{call}"
        );
    }
}

#[test]
fn go_serve_content_and_serve_file_anchor_expected_statuses_and_headers() {
    let empty = AnchorRules::empty();
    let go = go_rules();
    let calls = [
        r#"http.ServeContent(w, r, obj.Name, obj.ModTime, rs)"#,
        r#"http.ServeFile(w, r, filePath)"#,
        "http.ServeContent(\n\tw,\n\tr,\n\tobj.Name,\n\tobj.ModTime,\n\trs,\n)",
        "http.\n\tServeFile (w, r, filePath)",
    ];
    for call in calls {
        assert_serve_semantics(call, &empty);
        assert_serve_semantics(call, &go);
    }
}

#[test]
fn go_serve_content_keel_mediastore_fixture_passes_repo_verification() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = r#"package mediastore

import (
	"io"
	"net/http"
	"time"
)

func (s *Store) serveBlob(w http.ResponseWriter, r *http.Request, name string, mod time.Time, rs io.ReadSeeker) {
	http.ServeContent(w, r, name, mod, rs)
}
"#;
    fs::write(dir.path().join("mediastore.go"), src).expect("write");
    let line = "\thttp.ServeContent(w, r, name, mod, rs)";
    let rules = AnchorRules::empty();
    for code in [200u16, 206, 304, 416] {
        assert!(verify_in_repo(
            dir.path(),
            &rules,
            "mediastore.go",
            10,
            line,
            ElementKind::StatusCode,
            AnchorTarget::status_code(code),
        ));
    }
    for name in ["Range", "If-None-Match"] {
        assert!(verify_in_repo(
            dir.path(),
            &rules,
            "mediastore.go",
            10,
            line,
            ElementKind::Param,
            AnchorTarget::parameter(name, ParameterLocation::Header),
        ));
        assert!(!verify_in_repo(
            dir.path(),
            &rules,
            "mediastore.go",
            10,
            line,
            ElementKind::Security,
            AnchorTarget::api_key(name),
        ));
    }
    for name in ["Accept-Ranges", "Content-Range"] {
        assert!(verify_in_repo(
            dir.path(),
            &rules,
            "mediastore.go",
            10,
            line,
            ElementKind::Header,
            AnchorTarget::identifier(name),
        ));
    }
    assert!(!verify_in_repo(
        dir.path(),
        &rules,
        "mediastore.go",
        10,
        line,
        ElementKind::StatusCode,
        AnchorTarget::status_code(404),
    ));
}

#[test]
fn go_redirect_anchors_location_response_header_and_explicit_status() {
    let go = go_rules();
    let cases = [
        (
            r#"http.Redirect(w, r, target, http.StatusMovedPermanently)"#,
            301u16,
        ),
        (r#"http.Redirect(w, r, target, http.StatusFound)"#, 302),
        (r#"http.Redirect(w, r, target, http.StatusSeeOther)"#, 303),
        (
            r#"http.Redirect(w, r, target, http.StatusTemporaryRedirect)"#,
            307,
        ),
        (
            r#"http.Redirect(w, r, target, http.StatusPermanentRedirect)"#,
            308,
        ),
        (r#"http.Redirect(w, r, target, 303)"#, 303),
    ];

    for (call, expected_status) in cases {
        for name in ["Location", "location", "LOCATION"] {
            assert!(
                matches_span(
                    "go",
                    &go,
                    ElementKind::Header,
                    &AnchorTarget::identifier(name),
                    call,
                ),
                "expected Location response header to anchor in:\n{call}"
            );
            // Must never anchor HeaderUse::Read / ApiKey / request Header param.
            assert!(
                !matches_span(
                    "go",
                    &go,
                    ElementKind::Security,
                    &AnchorTarget::api_key(name),
                    call,
                ),
                "expected ApiKey({name}) to be REJECTED in:\n{call}"
            );
            assert!(
                !matches_span(
                    "go",
                    &go,
                    ElementKind::Param,
                    &AnchorTarget::parameter(name, ParameterLocation::Header),
                    call,
                ),
                "expected request header param {name} to be REJECTED in:\n{call}"
            );
        }

        // Other response headers must not anchor.
        for name in ["Accept-Ranges", "Content-Range", "Set-Cookie", "Range"] {
            assert!(
                !matches_span(
                    "go",
                    &go,
                    ElementKind::Header,
                    &AnchorTarget::identifier(name),
                    call,
                ),
                "expected response header {name} to be REJECTED in:\n{call}"
            );
        }

        // Explicit redirect status matches; other statuses do not.
        assert!(
            matches_span(
                "go",
                &go,
                ElementKind::StatusCode,
                &AnchorTarget::status_code(expected_status),
                call,
            ),
            "expected status {expected_status} to anchor in:\n{call}"
        );
        for other in [200u16, 301, 302, 303, 307, 308, 404] {
            if other == expected_status {
                continue;
            }
            assert!(
                !matches_span(
                    "go",
                    &go,
                    ElementKind::StatusCode,
                    &AnchorTarget::status_code(other),
                    call,
                ),
                "expected unrelated status {other} to be REJECTED in:\n{call}"
            );
        }
    }
}

#[test]
fn go_stdlib_anti_spoofing_rejects_comments_strings_wrappers_and_other_languages() {
    let go = go_rules();
    let serve_spoofs = [
        r#"// http.ServeContent(w, r, name, mod, rs)"#,
        r#"/* http.ServeContent(w, r, name, mod, rs) */"#,
        r#"log.Println("http.ServeContent(w, r, name, mod, rs)")"#,
        "msg := `http.ServeContent(w, r, name, mod, rs)`",
        "msg := `line1\nhttp.ServeContent(w, r, name, mod, rs)\nline3`",
        r#"myServeContent(w, r, name, mod, rs)"#,
        r#"foo.http.ServeContent(w, r, name, mod, rs)"#,
        r#"myhttp.ServeContent(w, r, name, mod, rs)"#,
        r#"http.ServeContentWrapper(w, r, name, mod, rs)"#,
        r#"var f = http.ServeContent"#,
        "var f = http.ServeContent\n(other())",
        r#"fmt.Println('http.ServeContent(')"#,
        r#"// http.ServeFile(w, r, path)"#,
        r#"msg := `http.ServeFile(w, r, path)`"#,
        r#"myServeFile(w, r, path)"#,
        r#"foo.http.ServeFile(w, r, path)"#,
        r#"myhttp.ServeFile(w, r, path)"#,
        r#"http.ServeFileHandler(w, r, path)"#,
    ];
    for text in serve_spoofs {
        assert!(
            !matches_span(
                "go",
                &go,
                ElementKind::StatusCode,
                &AnchorTarget::status_code(206),
                text,
            ),
            "spoofed ServeContent/ServeFile status 206 matched:\n{text}"
        );
        assert!(
            !matches_span(
                "go",
                &go,
                ElementKind::Param,
                &AnchorTarget::parameter("Range", ParameterLocation::Header),
                text,
            ),
            "spoofed ServeContent/ServeFile Range matched:\n{text}"
        );
        assert!(
            !matches_span(
                "go",
                &go,
                ElementKind::Header,
                &AnchorTarget::identifier("Accept-Ranges"),
                text,
            ),
            "spoofed ServeContent/ServeFile Accept-Ranges matched:\n{text}"
        );
    }

    let redirect_spoofs = [
        r#"// http.Redirect(w, r, url, http.StatusSeeOther)"#,
        r#"/* http.Redirect(w, r, url, 303) */"#,
        r#"log.Println("http.Redirect(w, r, url, 303)")"#,
        "msg := `http.Redirect(w, r, url, 303)`",
        "msg := `line1\nhttp.Redirect(w, r, url, 303)\nline3`",
        r#"myRedirect(w, r, url, 303)"#,
        r#"foo.http.Redirect(w, r, url, 303)"#,
        r#"myhttp.Redirect(w, r, url, 303)"#,
        r#"http.RedirectHandler(url, 303)"#,
        r#"var f = http.Redirect"#,
        "var f = http.Redirect\n(other())",
        r#"fmt.Println('http.Redirect(')"#,
        r#"a().http.Redirect(w, r, url, 303)"#,
    ];
    for text in redirect_spoofs {
        assert!(
            !matches_span(
                "go",
                &go,
                ElementKind::Header,
                &AnchorTarget::identifier("Location"),
                text,
            ),
            "spoofed http.Redirect Location matched:\n{text}"
        );
    }

    // Non-Go files must never honor Go stdlib anchors.
    let go_serve = r#"http.ServeContent(w, r, name, mod, rs)"#;
    let go_redirect = r#"http.Redirect(w, r, url, 303)"#;
    for ext in ["rs", "py", "js", "blood"] {
        assert!(!matches_span(
            ext,
            &go,
            ElementKind::StatusCode,
            &AnchorTarget::status_code(206),
            go_serve,
        ));
        assert!(!matches_span(
            ext,
            &go,
            ElementKind::Param,
            &AnchorTarget::parameter("Range", ParameterLocation::Header),
            go_serve,
        ));
        assert!(!matches_span(
            ext,
            &go,
            ElementKind::Header,
            &AnchorTarget::identifier("Accept-Ranges"),
            go_serve,
        ));
        assert!(!matches_span(
            ext,
            &go,
            ElementKind::Header,
            &AnchorTarget::identifier("Location"),
            go_redirect,
        ));
    }

    // Multi-line raw backtick string verified through CitationReader's repo path.
    let dir = tempfile::tempdir().expect("tempdir");
    let raw_src = "package main\n\nvar doc = `\nhttp.ServeContent(w, r, name, mod, rs)\nhttp.Redirect(w, r, url, 303)\n`\n";
    fs::write(dir.path().join("raw.go"), raw_src).expect("write");
    assert!(!verify_in_repo(
        dir.path(),
        &go,
        "raw.go",
        4,
        "http.ServeContent(w, r, name, mod, rs)",
        ElementKind::StatusCode,
        AnchorTarget::status_code(206),
    ));
    assert!(!verify_in_repo(
        dir.path(),
        &go,
        "raw.go",
        5,
        "http.Redirect(w, r, url, 303)",
        ElementKind::Header,
        AnchorTarget::identifier("Location"),
    ));
}

#[test]
fn standalone_verify_and_port_gate_accept_go_stdlib_against_blood_contract() {
    let spec_yaml = r#"openapi: 3.1.0
info:
  title: KeelMedia
  version: "0.1.0"
paths:
  /objects/{id}:
    get:
      parameters:
        - name: id
          in: path
          required: true
          schema:
            type: string
        - name: Range
          in: header
          schema:
            type: string
        - name: If-None-Match
          in: header
          schema:
            type: string
      responses:
        "200":
          description: OK
          headers:
            Accept-Ranges:
              schema:
                type: string
        "206":
          description: Partial Content
          headers:
            Content-Range:
              schema:
                type: string
        "304":
          description: Not Modified
        "416":
          description: Range Not Satisfiable
  /login:
    get:
      responses:
        "303":
          description: See Other
          headers:
            Location:
              schema:
                type: string
"#;

    let go_repo = tempfile::tempdir().expect("go tempdir");
    fs::write(
        go_repo.path().join("main.go"),
        r#"package main

import (
	"io"
	"net/http"
	"time"
)

func register(mux *http.ServeMux) {
	mux.HandleFunc("GET /objects/{id}", serveObject)
	mux.HandleFunc("GET /login", loginRedirect)
}

func serveObject(w http.ResponseWriter, r *http.Request) {
	var rs io.ReadSeeker
	_ = r.PathValue("id")
	http.ServeContent(w, r, "blob.bin", time.Time{}, rs)
}

func loginRedirect(w http.ResponseWriter, r *http.Request) {
	http.Redirect(w, r, "/auth/login", http.StatusSeeOther)
}
"#,
    )
    .expect("write go main.go");
    fs::write(go_repo.path().join("openapi.yaml"), spec_yaml).expect("write go openapi.yaml");

    let go_evidence = serde_json::json!({
        "$schema": nasca::io::openapi_emit::EVIDENCE_SCHEMA_URL,
        "openapi": "3.1.0",
        "format_version": "1.0",
        "elements": {
            "/paths/GET ~1objects~1{id}": {
                "evidence": "static",
                "citation": { "file": "main.go", "start_line": 10, "end_line": 10 }
            },
            "/paths/GET ~1objects~1{id}/parameters/0": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 16, "end_line": 16 }
            },
            "/paths/GET ~1objects~1{id}/parameters/1": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 17, "end_line": 17 }
            },
            "/paths/GET ~1objects~1{id}/parameters/2": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 17, "end_line": 17 }
            },
            "/paths/GET ~1objects~1{id}/responses/200": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 17, "end_line": 17 }
            },
            "/paths/GET ~1objects~1{id}/responses/200/headers/Accept-Ranges": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 17, "end_line": 17 }
            },
            "/paths/GET ~1objects~1{id}/responses/206": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 17, "end_line": 17 }
            },
            "/paths/GET ~1objects~1{id}/responses/206/headers/Content-Range": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 17, "end_line": 17 }
            },
            "/paths/GET ~1objects~1{id}/responses/304": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 17, "end_line": 17 }
            },
            "/paths/GET ~1objects~1{id}/responses/416": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 17, "end_line": 17 }
            },
            "/paths/GET ~1login": {
                "evidence": "static",
                "citation": { "file": "main.go", "start_line": 11, "end_line": 11 }
            },
            "/paths/GET ~1login/responses/303": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 21, "end_line": 21 }
            },
            "/paths/GET ~1login/responses/303/headers/Location": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 21, "end_line": 21 }
            }
        }
    });
    fs::write(
        go_repo.path().join("evidence.json"),
        serde_json::to_string_pretty(&go_evidence).expect("json"),
    )
    .expect("write go evidence.json");

    // Blood explicit contract mirroring the Go stdlib behavior.
    let blood_repo = tempfile::tempdir().expect("blood tempdir");
    fs::write(
        blood_repo.path().join("api.blood"),
        r#"namespace keel.media

@derive(http.Api)
pub service MediaApi {
    @http.get(path: "/objects/{id}")
    fn serve_object(id: str) -> http.Response

    @http.get(path: "/login", status: 303)
    fn login() -> http.Response
}
"#,
    )
    .expect("write api.blood");
    fs::write(blood_repo.path().join("openapi.yaml"), spec_yaml).expect("write blood openapi.yaml");
    let blood_evidence = serde_json::json!({
        "$schema": nasca::io::openapi_emit::EVIDENCE_SCHEMA_URL,
        "openapi": "3.1.0",
        "format_version": "1.0",
        "elements": {
            "/paths/GET ~1objects~1{id}": {
                "evidence": "static",
                "citation": { "file": "api.blood", "start_line": 5, "end_line": 5 }
            },
            "/paths/GET ~1objects~1{id}/parameters/0": {
                "evidence": "cited",
                "citation": { "file": "api.blood", "start_line": 6, "end_line": 6 }
            },
            "/paths/GET ~1objects~1{id}/parameters/1": {
                "evidence": "cited",
                "citation": { "file": "api.blood", "start_line": 6, "end_line": 6 }
            },
            "/paths/GET ~1objects~1{id}/parameters/2": {
                "evidence": "cited",
                "citation": { "file": "api.blood", "start_line": 6, "end_line": 6 }
            },
            "/paths/GET ~1objects~1{id}/responses/200": {
                "evidence": "cited",
                "citation": { "file": "api.blood", "start_line": 6, "end_line": 6 }
            },
            "/paths/GET ~1objects~1{id}/responses/200/headers/Accept-Ranges": {
                "evidence": "cited",
                "citation": { "file": "api.blood", "start_line": 6, "end_line": 6 }
            },
            "/paths/GET ~1objects~1{id}/responses/206": {
                "evidence": "cited",
                "citation": { "file": "api.blood", "start_line": 6, "end_line": 6 }
            },
            "/paths/GET ~1objects~1{id}/responses/206/headers/Content-Range": {
                "evidence": "cited",
                "citation": { "file": "api.blood", "start_line": 6, "end_line": 6 }
            },
            "/paths/GET ~1objects~1{id}/responses/304": {
                "evidence": "cited",
                "citation": { "file": "api.blood", "start_line": 6, "end_line": 6 }
            },
            "/paths/GET ~1objects~1{id}/responses/416": {
                "evidence": "cited",
                "citation": { "file": "api.blood", "start_line": 6, "end_line": 6 }
            },
            "/paths/GET ~1login": {
                "evidence": "static",
                "citation": { "file": "api.blood", "start_line": 8, "end_line": 8 }
            },
            "/paths/GET ~1login/responses/303": {
                "evidence": "cited",
                "citation": { "file": "api.blood", "start_line": 8, "end_line": 8 }
            },
            "/paths/GET ~1login/responses/303/headers/Location": {
                "evidence": "cited",
                "citation": { "file": "api.blood", "start_line": 9, "end_line": 9 }
            }
        }
    });
    fs::write(
        blood_repo.path().join("evidence.json"),
        serde_json::to_string_pretty(&blood_evidence).expect("json"),
    )
    .expect("write blood evidence.json");

    let run = |cwd: &Path, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_nasca"))
            .current_dir(cwd)
            .env("GIT_CEILING_DIRECTORIES", cwd)
            .args(args)
            .output()
            .expect("nasca")
    };

    // Standalone verify on the Go repo exits 0 with zero stale citations.
    let verify_out = run(
        go_repo.path(),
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
    let verify_stdout = String::from_utf8_lossy(&verify_out.stdout);
    let verify_stderr = String::from_utf8_lossy(&verify_out.stderr);
    assert!(
        verify_out.status.success(),
        "go verify failed:\nstdout: {verify_stdout}\nstderr: {verify_stderr}"
    );
    let verify_json: serde_json::Value =
        serde_json::from_str(&verify_stdout).expect("parse verify json");
    assert!(
        verify_json["stale"].as_array().expect("stale").is_empty(),
        "unexpected stale citations:\n{verify_stdout}"
    );

    // `changes --profile port --port-source <go_repo>` compares Blood explicit contract vs Go stdlib.
    let spec_a = blood_repo.path().join("openapi.yaml").display().to_string();
    let spec_b = go_repo.path().join("openapi.yaml").display().to_string();
    let port_src = go_repo.path().display().to_string();
    let port_out = run(
        blood_repo.path(),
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
    let port_json: serde_json::Value = serde_json::from_str(&port_stdout).expect("parse port json");
    assert_eq!(
        port_json["port_gate"]["passed"],
        serde_json::Value::Bool(true),
        "expected port_gate.passed == true:\n{port_stdout}"
    );
    assert_eq!(
        port_json["port_gate"]["evidence_stale"], 0,
        "expected port_gate.evidence_stale == 0:\n{port_stdout}"
    );
    assert_eq!(
        port_json["port_gate"]["evidence_uncovered"], 0,
        "expected port_gate.evidence_uncovered == 0:\n{port_stdout}"
    );
    assert_eq!(
        port_json["sides"]["to"]["evidence_elements"], 13,
        "expected all 13 Go evidence elements checked:\n{port_stdout}"
    );

    // Negative CLI check: wrong headers, wrong statuses, and ApiKey claims must fail anchorMismatch.
    let bad_spec = r#"openapi: 3.1.0
info:
  title: KeelMediaBad
  version: "0.1.0"
paths:
  /objects/{id}:
    get:
      security:
        - rangeKey: []
      parameters:
        - name: id
          in: path
          required: true
          schema:
            type: string
      responses:
        "404":
          description: Not Found
          headers:
            Set-Cookie:
              schema:
                type: string
  /login:
    get:
      security:
        - locKey: []
      responses:
        "302":
          description: Found
          headers:
            X-Other:
              schema:
                type: string
components:
  securitySchemes:
    rangeKey:
      type: apiKey
      in: header
      name: Range
    locKey:
      type: apiKey
      in: header
      name: Location
"#;
    let bad_evidence = serde_json::json!({
        "$schema": nasca::io::openapi_emit::EVIDENCE_SCHEMA_URL,
        "openapi": "3.1.0",
        "format_version": "1.0",
        "elements": {
            "/paths/GET ~1objects~1{id}": {
                "evidence": "static",
                "citation": { "file": "main.go", "start_line": 10, "end_line": 10 }
            },
            "/paths/GET ~1objects~1{id}/parameters/0": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 16, "end_line": 16 }
            },
            "/paths/GET ~1objects~1{id}/security": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 17, "end_line": 17 }
            },
            "/paths/GET ~1objects~1{id}/responses/404": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 17, "end_line": 17 }
            },
            "/paths/GET ~1objects~1{id}/responses/404/headers/Set-Cookie": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 17, "end_line": 17 }
            },
            "/paths/GET ~1login": {
                "evidence": "static",
                "citation": { "file": "main.go", "start_line": 11, "end_line": 11 }
            },
            "/paths/GET ~1login/security": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 21, "end_line": 21 }
            },
            "/paths/GET ~1login/responses/302": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 21, "end_line": 21 }
            },
            "/paths/GET ~1login/responses/302/headers/X-Other": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 21, "end_line": 21 }
            },
            "/components/securitySchemes/rangeKey": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 17, "end_line": 17 }
            },
            "/components/securitySchemes/locKey": {
                "evidence": "cited",
                "citation": { "file": "main.go", "start_line": 21, "end_line": 21 }
            }
        }
    });
    fs::write(go_repo.path().join("bad.yaml"), bad_spec).expect("write bad.yaml");
    fs::write(
        go_repo.path().join("bad-evidence.json"),
        serde_json::to_string_pretty(&bad_evidence).expect("json"),
    )
    .expect("write bad-evidence.json");
    let bad_out = run(
        go_repo.path(),
        &[
            "verify",
            "--spec",
            "bad.yaml",
            "--evidence",
            "bad-evidence.json",
            "--strict",
            "--json",
        ],
    );
    assert!(
        !bad_out.status.success(),
        "expected bad spec verify failure"
    );
    let bad_stdout = String::from_utf8_lossy(&bad_out.stdout);
    let bad_json: serde_json::Value =
        serde_json::from_str(&bad_stdout).expect("parse bad verify json");
    let bad_stale: Vec<(&str, &str)> = bad_json["stale"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| Some((row["pointer"].as_str()?, row["reason"].as_str()?)))
        .collect();
    for ptr in [
        "/paths/GET ~1objects~1{id}/responses/404",
        "/paths/GET ~1objects~1{id}/responses/404/headers/Set-Cookie",
        "/paths/GET ~1login/responses/302",
        "/paths/GET ~1login/responses/302/headers/X-Other",
        "/components/securitySchemes/rangeKey",
        "/components/securitySchemes/locKey",
    ] {
        assert!(
            bad_stale.contains(&(ptr, "anchorMismatch")),
            "expected anchorMismatch for {ptr}, got: {bad_stale:?}\n{bad_stdout}"
        );
    }
}
