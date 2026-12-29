//! Blood `@derive(http.Api)` typed handler returns anchor implicit `200`
//! with anti-spoofing context verification (issue #236).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use nasca::core::citation::SourceKind;
use nasca::core::evidence::ElementKind;
use nasca::core::fragment::Citation;
use nasca::core::lexical::Family;
use nasca::io::citation_reader::{
    AnchorLanguage, AnchorRules, AnchorTarget, CitationReader, ElementRequest,
    status_code_anchor_matches_in,
};
use serde_json::{Value, json};

struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    fn new(label: &str) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("scratch/tmp");
        let path = base.join(format!(
            "blood-api-implicit-ok-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create scratch dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn write(&self, rel: &str, content: &str) {
        let full = self.path.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        fs::write(full, content).expect("write fixture file");
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn line_citation(root: &Path, rel: &str, start_line: u32, end_line: u32) -> Citation {
    let content = fs::read_to_string(root.join(rel)).expect("read cited file");
    let lines: Vec<&str> = content.lines().collect();
    let snippet = lines[(start_line - 1) as usize..end_line as usize].join("\n");
    Citation {
        file: rel.to_owned(),
        start_line,
        end_line,
        snippet,
    }
}

fn verify_status(root: &Path, rel: &str, start_line: u32, end_line: u32, code: u16) -> bool {
    let reader = CitationReader::new(root).expect("citation reader");
    let citation = line_citation(root, rel, start_line, end_line);
    let req = ElementRequest::new(
        "route:GET /test",
        ElementKind::StatusCode,
        format!("/responses/{code}"),
        SourceKind::LlmDraft,
        citation,
        AnchorTarget::status_code(code),
    );
    reader
        .verify_element_citation(&req, &AnchorRules::empty())
        .is_kept()
}

fn run_nasca(cwd: &Path, args: &[&str]) -> Output {
    let tmp = Path::new(env!("CARGO_MANIFEST_DIR")).join("scratch/tmp");
    fs::create_dir_all(&tmp).expect("create scratch tmp");
    Command::new(env!("CARGO_BIN_EXE_nasca"))
        .current_dir(cwd)
        .env("TMPDIR", &tmp)
        .args(args)
        .output()
        .expect("run nasca")
}

#[test]
fn typed_layer_method_anchors_implicit_200_exact_repro() {
    let dir = ScratchDir::new("repro");
    dir.write(
        "api.blood",
        r#"@derive(std.Json)
pub struct Health {
    pub ok: bool,
}

@derive(http.Api)
pub service Api {
    @http.get(path: "/healthz")
    fn healthz() -> Health
}

layer ApiLive: Api {
    fn healthz() -> Health {
        Health { ok: true }
    }
}
"#,
    );

    // Line 13: `    fn healthz() -> Health {` inside `layer ApiLive: Api`.
    assert!(verify_status(dir.path(), "api.blood", 13, 13, 200));
    // Line 9: `    fn healthz() -> Health` inside `@derive(http.Api) service Api`.
    assert!(verify_status(dir.path(), "api.blood", 9, 9, 200));
    // Line 8: `    @http.get(path: "/healthz")` annotation span.
    assert!(verify_status(dir.path(), "api.blood", 8, 8, 200));
    // Lines 8..=9 together.
    assert!(verify_status(dir.path(), "api.blood", 8, 9, 200));

    // Non-200 codes MUST fail closed!
    for code in [201, 202, 204, 400, 404, 500] {
        assert!(
            !verify_status(dir.path(), "api.blood", 13, 13, code),
            "layer signature must not anchor {code}"
        );
        assert!(
            !verify_status(dir.path(), "api.blood", 9, 9, code),
            "service signature must not anchor {code}"
        );
        assert!(
            !verify_status(dir.path(), "api.blood", 8, 8, code),
            "@http.get must not anchor {code}"
        );
    }
}

#[test]
fn cross_file_service_and_layer_same_dir_and_referenced_package() {
    // 1. Same-directory sibling `.blood` files.
    let same_dir = ScratchDir::new("cross-same-dir");
    same_dir.write(
        "src/contract.blood",
        r#"@derive(http.Api)
pub service RagaApi {
    @http.get(path: "/ragas")
    fn list() -> Vec<RagaView>

    @http.get(path: "/banner")
    fn banner() -> str

    @http.get(path: "/pieces/{id}")
    fn piece(id: u64) -> raga.PieceView needs { Db } fails { NotFound }

    @http.post(path: "/pieces", status: 201)
    fn create(req: CreatePiece) -> PieceView
}
"#,
    );
    same_dir.write(
        "src/live.blood",
        r#"pub layer ApiLive(db: Db): RagaApi needs { Clock } {
    fn list() -> Vec<RagaView> {
        Vec.new()
    }

    fn banner() -> str {
        "ok"
    }

    fn piece(id: u64) -> raga.PieceView needs { Db } fails { NotFound } {
        fail NotFound
    }

    fn create(req: CreatePiece) -> PieceView {
        PieceView { id: 1 }
    }

    fn helper() -> Health {
        Health { ok: true }
    }
}
"#,
    );

    assert!(verify_status(same_dir.path(), "src/live.blood", 2, 2, 200));
    assert!(verify_status(same_dir.path(), "src/live.blood", 6, 6, 200));
    assert!(verify_status(
        same_dir.path(),
        "src/live.blood",
        10,
        10,
        200
    ));
    // `create` has `status: 201` on the service declaration -> NOT implicit 200!
    assert!(!verify_status(
        same_dir.path(),
        "src/live.blood",
        14,
        14,
        200
    ));
    // `helper` is NOT declared on `RagaApi` -> NOT implicit 200!
    assert!(!verify_status(
        same_dir.path(),
        "src/live.blood",
        18,
        18,
        200
    ));

    // 2. Cross-package referenced namespace (`pkg/api/service.blood` + `hosts/server/live.blood`).
    let cross_pkg = ScratchDir::new("cross-pkg");
    cross_pkg.write(
        "pkg/api/service.blood",
        r#"namespace raga.api

@derive(http.Api)
pub service Api {
    @http.get(path: "/healthz")
    fn healthz() -> Health
}
"#,
    );
    cross_pkg.write(
        "hosts/server/live.blood",
        r#"namespace raga.server

pub layer ApiLive(cfg: Config): raga.api.Api {
    fn healthz() -> Health {
        Health { ok: true }
    }
}
"#,
    );
    assert!(verify_status(
        cross_pkg.path(),
        "hosts/server/live.blood",
        4,
        4,
        200
    ));
}

#[test]
fn all_http_verb_annotations_anchor_200_unless_non_200_status_or_explicit_response() {
    let dir = ScratchDir::new("verbs");
    dir.write(
        "api.blood",
        r#"@derive(http.Api)
pub service Api {
    @http.get(path: "/a")
    fn a() -> A
    @http.post(path: "/b")
    fn b() -> B
    @http.put(path: "/c")
    fn c() -> C
    @http.patch(path: "/d")
    fn d() -> D
    @http.delete(path: "/e")
    fn e() -> E
    @http.head(path: "/f")
    fn f() -> F
    @http.options(path: "/g")
    fn g() -> G
    @http.post(path: "/created", status: 201)
    fn created() -> Item
    @http.get(path: "/explicit-ok", status: 200)
    fn explicit_ok() -> Item
    @http.post(path: "/dynamic-status", status: CREATED_STATUS)
    fn dynamic_status() -> Item
    @http.get(path: "/raw")
    fn raw() -> http.Response
    @http.get(path: "/with")
    fn with_item() -> http.With<Item>
    @http.get(path: "/head")
    fn head_item() -> http.ResponseHead
    @http.get(path: "/unit")
    fn unit_item() -> ()
    @http.get(path: "/status-in-path/status:201")
    fn status_in_path() -> Item
}
"#,
    );

    for line in [3u32, 5, 7, 9, 11, 13, 15, 19, 31] {
        assert!(
            verify_status(dir.path(), "api.blood", line, line, 200),
            "line {line} should anchor 200"
        );
        assert!(
            !verify_status(dir.path(), "api.blood", line, line, 201),
            "line {line} must not anchor 201"
        );
    }

    // Explicit non-200 or non-literal `status:`.
    assert!(!verify_status(dir.path(), "api.blood", 17, 17, 200));
    assert!(!verify_status(dir.path(), "api.blood", 17, 18, 200));
    assert!(verify_status(dir.path(), "api.blood", 17, 17, 201));
    assert!(!verify_status(dir.path(), "api.blood", 21, 21, 200));
    assert!(!verify_status(dir.path(), "api.blood", 21, 22, 200));

    // Explicit response wrapper types: BOTH attr line alone AND attr+fn AND fn alone fail for 200.
    for attr_line in [23u32, 25, 27, 29] {
        assert!(
            !verify_status(dir.path(), "api.blood", attr_line, attr_line, 200),
            "attr line {attr_line} for explicit response wrapper must fail for 200"
        );
        assert!(
            !verify_status(dir.path(), "api.blood", attr_line, attr_line + 1, 200),
            "attr+fn lines {attr_line}..={} must fail for 200",
            attr_line + 1
        );
        assert!(
            !verify_status(dir.path(), "api.blood", attr_line + 1, attr_line + 1, 200),
            "fn line {} must fail for 200",
            attr_line + 1
        );
    }
}

#[test]
fn negatives_fail_closed_anti_spoofing() {
    let dir = ScratchDir::new("negatives");
    dir.write(
        "negatives.blood",
        r#"fn helper() -> Health {
    Health { ok: true }
}

service PlainService {
    fn healthz() -> Health
}

layer PlainLive: PlainService {
    fn healthz() -> Health {
        Health { ok: true }
    }
}

// @derive(http.Api)
service CommentSpoof {
    // @http.get(path: "/healthz")
    fn healthz() -> Health
}

@derive(http.Api)
service RealApi {
    @http.get(path: "/raw")
    fn raw() -> http.Response

    @http.get(path: "/with-health")
    fn with_health() -> http.With<Health>

    @http.get(path: "/bare-resp")
    fn bare_resp() -> Response

    @http.get(path: "/bare-with")
    fn bare_with() -> With<Health>

    @http.get(path: "/resp-head")
    fn resp_head() -> ResponseHead

    @http.get(path: "/unit")
    fn unit() -> ()
}

layer RealLive: RealApi {
    fn raw() -> http.Response {
        fn inner_helper() -> Health {
            Health { ok: true }
        }
        http.Response.no_content()
    }

    fn with_health() -> http.With<Health> {
        http.With.created(Health { ok: true })
    }

    fn bare_resp() -> Response {
        Response.no_content()
    }

    fn bare_with() -> With<Health> {
        With.created(Health { ok: true })
    }

    fn resp_head() -> ResponseHead {
        ResponseHead.no_content()
    }

    fn unit() -> () {
        ()
    }
}

fn string_spoof() {
    let s = "
@http.get(path: \"/healthz\")
fn healthz() -> Health {
";
}
"#,
    );

    // Plain helper function.
    assert!(!verify_status(dir.path(), "negatives.blood", 1, 1, 200));
    // Non-`@derive(http.Api)` service + layer.
    assert!(!verify_status(dir.path(), "negatives.blood", 6, 6, 200));
    assert!(!verify_status(dir.path(), "negatives.blood", 10, 10, 200));
    // Comment-spoofed `@derive(http.Api)`.
    assert!(!verify_status(dir.path(), "negatives.blood", 18, 18, 200));
    // Explicit response wrappers in layer.
    for line in [43u32, 44, 50, 54, 58, 62, 66] {
        assert!(
            !verify_status(dir.path(), "negatives.blood", line, line, 200),
            "line {line} must fail closed for 200"
        );
    }
    // String-spoofed `@http.get` and `fn healthz() -> Health {`.
    assert!(!verify_status(dir.path(), "negatives.blood", 72, 74, 200));

    // Direct `status_code_anchor_matches_in` without CitationReader context MUST
    // reject bare `fn helper() -> Health {`!
    assert!(!status_code_anchor_matches_in(
        "fn helper() -> Health {",
        200,
        &AnchorRules::empty(),
        AnchorLanguage::Other(Family::Blood),
    ));
}

#[test]
fn response_field_list_200_also_anchors_typed_api_handler() {
    let dir = ScratchDir::new("list-200");
    dir.write(
        "api.blood",
        r#"@derive(http.Api)
pub service Api {
    @http.get(path: "/items")
    fn list() -> Vec<Item>
}

layer ApiLive: Api {
    fn list() -> Vec<Item> {
        Vec.new()
    }
}
"#,
    );
    let reader = CitationReader::new(dir.path()).expect("citation reader");
    let citation = line_citation(dir.path(), "api.blood", 8, 8);
    let req = ElementRequest::new(
        "route:GET /items",
        ElementKind::ResponseField,
        "/responses/200/content/application~1json/schema/items",
        SourceKind::LlmDraft,
        citation,
        AnchorTarget::status_code(200),
    );
    assert!(
        reader
            .verify_element_citation(&req, &AnchorRules::empty())
            .is_kept()
    );
}

#[test]
fn standalone_verify_strict_and_port_source_accept_typed_api_implicit_200() {
    let src_dir = ScratchDir::new("src-repo");
    src_dir.write(
        "api.blood",
        r#"@derive(std.Json)
pub struct Health {
    pub ok: bool,
}

@derive(http.Api)
pub service Api {
    @http.get(path: "/healthz")
    fn healthz() -> Health
}

layer ApiLive: Api {
    fn healthz() -> Health {
        Health { ok: true }
    }
}
"#,
    );
    let spec = r##"openapi: 3.1.0
info:
  title: Blood API
  version: 0.1.0
paths:
  /healthz:
    get:
      responses:
        "200":
          description: ok
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/Health"
components:
  schemas:
    Health:
      type: object
      required: [ok]
      properties:
        ok:
          type: boolean
"##;
    src_dir.write("openapi.yaml", spec);

    let ev = json!({
        "$schema": nasca::io::openapi_emit::EVIDENCE_SCHEMA_URL,
        "openapi": "3.1.0",
        "format_version": "1.0",
        "elements": {
            "/paths/GET ~1healthz": {
                "evidence": "cited",
                "citation": { "file": "api.blood", "start_line": 8, "end_line": 9 }
            },
            "/paths/GET ~1healthz/responses/200": {
                "evidence": "cited",
                "citation": { "file": "api.blood", "start_line": 13, "end_line": 13 }
            },
            "/components/schemas/Health": {
                "evidence": "static",
                "citation": { "file": "api.blood", "start_line": 1, "end_line": 4 }
            },
            "/components/schemas/Health/properties/ok": {
                "evidence": "static",
                "citation": { "file": "api.blood", "start_line": 3, "end_line": 3 }
            }
        }
    });
    src_dir.write(
        "evidence.json",
        &serde_json::to_string_pretty(&ev).expect("ev json"),
    );

    // 1. Standalone `nasca verify --strict --json`.
    let out = run_nasca(
        src_dir.path(),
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
        "verify --strict failed:\nstdout: {stdout}\nstderr: {stderr}"
    );
    let json: Value = serde_json::from_str(&stdout).expect("verify json");
    assert!(
        json["stale"].as_array().expect("stale").is_empty(),
        "unexpected stale citations: {stdout}"
    );

    // 2. `nasca changes --profile port --port-source`.
    let other_dir = ScratchDir::new("port-base");
    other_dir.write("openapi.yaml", spec);
    other_dir.write(
        "evidence.json",
        &serde_json::to_string_pretty(&ev).expect("ev json"),
    );
    let spec_a = other_dir.path().join("openapi.yaml").display().to_string();
    let spec_b = src_dir.path().join("openapi.yaml").display().to_string();
    let port_src = src_dir.path().display().to_string();
    let port_out = run_nasca(
        other_dir.path(),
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
    let port_json: Value = serde_json::from_str(&port_stdout).expect("port json");
    assert_eq!(
        port_json["port_gate"]["passed"],
        json!(true),
        "{port_stdout}"
    );
    assert_eq!(
        port_json["port_gate"]["evidence_stale"],
        json!(0),
        "{port_stdout}"
    );
}

#[test]
fn attr_anti_spoofing_regressions_2a_2b_2c() {
    let dir = ScratchDir::new("attr-regressions");
    dir.write(
        "api.blood",
        r#"@derive(http.Api)
pub service Api {
    @http.get(path: "/healthz")
    fn healthz() -> Health
    @http.get(path: "/raw")
    fn raw() -> http.Response

    @http.get(path: "/multiline-raw")
    fn multiline_raw(
        req: http.Request,
    ) -> http.Response

    @http.delete(path: "/items/{id}")
    fn delete_item(id: u64)

    @http.get(path: "/map")
    fn map_view() -> Map<str, PieceView> fails { NotFound }
}
"#,
    );

    // 2a: Earlier `fn healthz() -> Health` in span must NOT bypass file check for
    // `@http.get(path: "/raw")` paired with `fn raw() -> http.Response`.
    assert!(!verify_status(dir.path(), "api.blood", 4, 5, 200));

    // 2b: Multiline `fn` signature starting inside the cited span must NOT
    // bypass the explicit-response rejection.
    assert!(!verify_status(dir.path(), "api.blood", 8, 9, 200));
    assert!(!verify_status(dir.path(), "api.blood", 8, 11, 200));

    // 2c: Implicit-unit `fn` with no `-> RetType` must be rejected like `-> ()`
    // both via CitationReader and via direct `status_code_anchor_matches_in`.
    assert!(!verify_status(dir.path(), "api.blood", 13, 13, 200));
    assert!(!verify_status(dir.path(), "api.blood", 13, 14, 200));
    assert!(!status_code_anchor_matches_in(
        "@http.delete(path: \"/items/{id}\")\nfn delete_item(id: u64)",
        200,
        &AnchorRules::empty(),
        AnchorLanguage::Other(Family::Blood),
    ));

    // Multi-arg generic return type with inline `fails` still anchors 200.
    assert!(verify_status(dir.path(), "api.blood", 16, 17, 200));
    assert!(verify_status(dir.path(), "api.blood", 17, 17, 200));
}

#[test]
fn ambiguous_same_named_api_services_and_test_dirs_fail_closed() {
    // Ambiguous same-named `@derive(http.Api)` services across sibling files.
    let amb = ScratchDir::new("ambiguous-svc");
    amb.write(
        "src/a.blood",
        r#"@derive(http.Api)
pub service Api {
    @http.get(path: "/x")
    fn x() -> Health
}
"#,
    );
    amb.write(
        "src/b.blood",
        r#"@derive(http.Api)
pub service Api {
    @http.post(path: "/x", status: 201)
    fn x() -> Health
}
"#,
    );
    amb.write(
        "src/live.blood",
        r#"layer Live: Api {
    fn x() -> Health {
        Health { ok: true }
    }
}
"#,
    );
    assert!(!verify_status(amb.path(), "src/live.blood", 2, 2, 200));

    // Test directory (`tests/` / `testdata/`) must NOT satisfy a production `layer`.
    let test_dir = ScratchDir::new("test-dir-svc");
    test_dir.write(
        "tests/fake_api.blood",
        r#"namespace raga.api

@derive(http.Api)
pub service Api {
    @http.get(path: "/healthz")
    fn healthz() -> Health
}
"#,
    );
    test_dir.write(
        "testdata/fake_api.blood",
        r#"namespace raga.data

@derive(http.Api)
pub service DataApi {
    @http.get(path: "/data")
    fn data() -> Health
}
"#,
    );
    test_dir.write(
        "src/live.blood",
        r#"layer Live: raga.api.Api {
    fn healthz() -> Health {
        Health { ok: true }
    }
}

layer DataLive: raga.data.DataApi {
    fn data() -> Health {
        Health { ok: true }
    }
}
"#,
    );
    assert!(!verify_status(test_dir.path(), "src/live.blood", 2, 2, 200));
    assert!(!verify_status(test_dir.path(), "src/live.blood", 8, 8, 200));
}
