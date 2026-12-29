//! Integration tests for issue #222: SSE citation anchors (Go, Blood,
//! generic JS/Rust/Python), anti-spoofing negatives, `x-nasca-sse` OpenAPI
//! emission, standalone `verify --strict`, and `PortGate` drift + prose
//! invariance.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use nasca::core::citation::SourceKind;
use nasca::core::discovery::{Method, Transport};
use nasca::core::evidence::ElementKind;
use nasca::core::fingerprint::{diff_fingerprints, fingerprint};
use nasca::core::fragment::{Citation, ResponseDraft, RouteFragment};
use nasca::core::sse_contract::{SseEventDraft, SseHeartbeatDraft, SseIdOrdering, SseStreamDraft};
use nasca::io::citation_reader::{
    AnchorRules, AnchorTarget, CitationReader, ElementRequest, anchor_language,
    anchor_text_for_span,
};
use nasca::io::openapi_emit::{EmitInput, emit};
use serde_json::Value;

fn scratch_dir(label: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("scratch")
        .join("tmp")
        .join("sse-contracts-tests")
        .join(format!("{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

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
// 1. Go & Blood & generic SSE event / heartbeat / reconnect anchors
// ---------------------------------------------------------------------------

#[test]
fn go_sse_event_heartbeat_and_reconnect_anchors() {
    assert!(matches_span(
        "go",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("progress"),
        r#"fmt.Fprintf(w, "event: progress\ndata: %s\n\n", payload)"#,
    ));
    assert!(matches_span(
        "go",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("done"),
        "fmt.Fprint(w, \"event: done\\n\")",
    ));
    assert!(matches_span(
        "go",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("progress"),
        "const evProgress = \"progress\"\nfmt.Fprintf(w, \"event: %s\\n\", evProgress)",
    ));
    assert!(matches_span(
        "go",
        ElementKind::ResponseField,
        &AnchorTarget::sse_heartbeat(": ping"),
        "fmt.Fprint(w, \": ping\\n\\n\")",
    ));
    assert!(matches_span(
        "go",
        ElementKind::Header,
        &AnchorTarget::sse_reconnect(),
        r#"lastID := r.Header.Get("Last-Event-ID")"#,
    ));
}

#[test]
fn blood_sse_event_and_heartbeat_and_const_binding_anchors() {
    assert!(matches_span(
        "blood",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("progress"),
        r#"let msg = SseEvent { event: "progress", data: payload }"#,
    ));
    assert!(matches_span(
        "blood",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("done"),
        "write_event(stream, \"done\", body)",
    ));
    assert!(matches_span(
        "blood",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("progress"),
        "let frame = \"event: progress\\ndata: {}\\n\\n\"",
    ));
    assert!(matches_span(
        "blood",
        ElementKind::ResponseField,
        &AnchorTarget::sse_heartbeat(": keepalive"),
        "write_raw(stream, \": keepalive\\n\\n\")",
    ));

    // Cross-file const binding in Go via CitationReader.
    let dir = scratch_dir("go-const-binding");
    fs::write(
        dir.join("events.go"),
        "package sse\n\nconst ProgressEvent = \"progress\"\n",
    )
    .expect("write events.go");
    fs::write(
        dir.join("handler.go"),
        "package sse\n\nimport \"fmt\"\n\nfunc Stream(w any) {\n\tfmt.Fprintf(w, \"event: %s\\n\", ProgressEvent)\n}\n",
    )
    .expect("write handler.go");
    assert!(verify_in_repo(
        &dir,
        "handler.go",
        6,
        6,
        "\tfmt.Fprintf(w, \"event: %s\\n\", ProgressEvent)",
        ElementKind::ResponseField,
        AnchorTarget::sse_event("progress"),
    ));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn generic_rust_js_python_sse_anchors() {
    assert!(matches_span(
        "rs",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("progress"),
        r#"let frame = "event: progress\n";"#,
    ));
    assert!(matches_span(
        "js",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("done"),
        r#"res.write("event: done\n\n");"#,
    ));
    assert!(matches_span(
        "py",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("progress"),
        r#"yield "event: progress\ndata: {}\n\n""#,
    ));
    assert!(matches_span(
        "rs",
        ElementKind::ResponseField,
        &AnchorTarget::sse_heartbeat(": ping"),
        r#"let hb = ": ping\n\n";"#,
    ));
    assert!(matches_span(
        "js",
        ElementKind::Header,
        &AnchorTarget::sse_reconnect(),
        r#"const lastId = req.header("Last-Event-ID");"#,
    ));
}

#[test]
fn sse_anchors_reject_comments_prose_and_mismatched_names() {
    // Comment-only event/heartbeat/reconnect must fail.
    assert!(!matches_span(
        "go",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("progress"),
        "// event: progress\nreturn nil",
    ));
    assert!(!matches_span(
        "go",
        ElementKind::ResponseField,
        &AnchorTarget::sse_heartbeat(": ping"),
        "// : ping\nreturn nil",
    ));
    assert!(!matches_span(
        "go",
        ElementKind::Header,
        &AnchorTarget::sse_reconnect(),
        "// r.Header.Get(\"Last-Event-ID\")\nreturn nil",
    ));
    // Raw prose strings unrelated to SSE formatting must fail.
    assert!(!matches_span(
        "go",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("progress"),
        r#"log.Println("handling event: progress in worker")"#,
    ));
    assert!(!matches_span(
        "go",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("progress"),
        r#"msg := "event: progress done""#,
    ));
    // Prefix / non-matching event names must fail.
    assert!(!matches_span(
        "go",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("progress"),
        r#"fmt.Fprintf(w, "event: progress_v2\n")"#,
    ));
    assert!(!matches_span(
        "go",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("done"),
        r#"fmt.Fprintf(w, "event: progress\n")"#,
    ));
    // Heartbeat without leading `:` must fail.
    assert!(!matches_span(
        "go",
        ElementKind::ResponseField,
        &AnchorTarget::sse_heartbeat(": ping"),
        r#"fmt.Fprint(w, "hint: ping\n\n")"#,
    ));
    // Bare non-SSE prose / log strings must fail.
    assert!(!matches_span(
        "go",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("progress"),
        r#"const doc = "event: progress""#,
    ));
    assert!(!matches_span(
        "go",
        ElementKind::ResponseField,
        &AnchorTarget::sse_heartbeat(": ping"),
        r#"log.Println(": ping")"#,
    ));
}

#[test]
fn sse_anchors_handle_utf8_boundaries_js_templates_and_rust_raw_prefixes() {
    // Multi-byte UTF-8 near the 120-byte window before `name:` must not panic.
    let prefix = "é".repeat(70);
    let blood_utf8 = format!("let note = \"{prefix}\"\nlet ev = SseEvent {{ name: \"progress\" }}");
    assert!(matches_span(
        "blood",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("progress"),
        &blood_utf8,
    ));
    // Non-ASCII character immediately preceding qualified const access must not panic.
    let go_utf8 =
        "const ProgressEvent = \"progress\"\n// noop\nlet msg = \"é\" + pkg.ProgressEvent";
    let _ = matches_span(
        "go",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("progress"),
        go_utf8,
    );
    // Single-line JS template literal with escaped `\n` splits properly.
    assert!(matches_span(
        "js",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("progress"),
        "res.write(`event: progress\\ndata: ${x}\\n\\n`)",
    ));
    // Earlier `r#type` must not mark a later normal Rust string as raw.
    assert!(matches_span(
        "rs",
        ElementKind::ResponseField,
        &AnchorTarget::sse_event("progress"),
        "let _ = r#type;\nlet frame = \"event: progress\\ndata: {}\\n\\n\";",
    ));
}

// ---------------------------------------------------------------------------
// 2. OpenAPI `x-nasca-sse` emission + standalone `verify --strict`
// ---------------------------------------------------------------------------

#[test]
fn emit_x_nasca_sse_and_standalone_verify_strict_passes() {
    let dir = scratch_dir("emit-and-verify");
    let go_src = concat!(
        "package main\n",
        "import (\n",
        "  \"fmt\"\n",
        "  \"net/http\"\n",
        ")\n",
        "func register(mux *http.ServeMux) { mux.HandleFunc(\"GET /events\", stream) }\n",
        "func stream(w http.ResponseWriter, r *http.Request) {\n",
        "  lastID := r.Header.Get(\"Last-Event-ID\")\n",
        "  _ = lastID\n",
        "  w.WriteHeader(200)\n",
        "  fmt.Fprint(w, \": ping\\n\\n\")\n",
        "  fmt.Fprint(w, \"event: progress\\ndata: {}\\n\\n\")\n",
        "  fmt.Fprint(w, \"event: done\\ndata: {}\\n\\n\")\n",
        "}\n",
    );
    fs::write(dir.join("server.go"), go_src).expect("write server.go");

    let cite = |line: u32, snippet: &str| Citation {
        file: "server.go".to_owned(),
        start_line: line,
        end_line: line,
        snippet: snippet.to_owned(),
    };

    let route = RouteFragment {
        task_id: "route:GET /events".to_owned(),
        method: Method::Get,
        operation_id: Some("streamEvents".to_owned()),
        path: "/events".to_owned(),
        transport: Transport::Sse,
        operation_citation: cite(
            6,
            "func register(mux *http.ServeMux) { mux.HandleFunc(\"GET /events\", stream) }",
        ),
        handler_citation: cite(7, "func stream(w http.ResponseWriter, r *http.Request) {"),
        summary: None,
        description: None,
        security: None,
        security_alternatives: Vec::new(),
        parameters: Vec::new(),
        request_body: None,
        responses: BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                content_type: Some("text/event-stream; charset=utf-8".to_owned()),
                schema_ref: None,
                properties: BTreeMap::new(),
                items: None,
                headers: BTreeMap::new(),
                citation: cite(10, "  w.WriteHeader(200)"),
                description: Some("Event stream".to_owned()),
                sse: Some(SseStreamDraft {
                    events: vec![
                        SseEventDraft {
                            name: "progress".to_owned(),
                            schema_ref: None,
                            properties: BTreeMap::new(),
                            terminal: false,
                            reset: false,
                            description: Some("Progress update".to_owned()),
                            citation: cite(
                                12,
                                "  fmt.Fprint(w, \"event: progress\\ndata: {}\\n\\n\")",
                            ),
                        },
                        SseEventDraft {
                            name: "done".to_owned(),
                            schema_ref: None,
                            properties: BTreeMap::new(),
                            terminal: true,
                            reset: false,
                            description: None,
                            citation: cite(13, "  fmt.Fprint(w, \"event: done\\ndata: {}\\n\\n\")"),
                        },
                    ],
                    id_ordering: SseIdOrdering::Monotonic,
                    last_event_id_reconnect: true,
                    heartbeat: Some(SseHeartbeatDraft {
                        comment: ": ping".to_owned(),
                        citation: cite(11, "  fmt.Fprint(w, \": ping\\n\\n\")"),
                    }),
                    reconnect_citation: Some(cite(
                        8,
                        "  lastID := r.Header.Get(\"Last-Event-ID\")",
                    )),
                    description: Some("Live event stream".to_owned()),
                }),
            },
        )]),
    };

    let emitted = emit(&EmitInput {
        title: Some("SSE Test".to_owned()),
        version: Some("1.0.0".to_owned()),
        servers: Vec::new(),
        schemas: &[],
        routes: &[route],
        evidence: &[],
        security_schemes: &[],
        nullable_pointers: Default::default(),
        inline_evidence: false,
        provenance: None,
        examples: &[],
    })
    .expect("emit openapi");

    assert!(emitted.yaml.contains("x-nasca-sse:"));
    assert!(
        emitted.yaml.contains("idOrdering: monotonic")
            || emitted.yaml.contains("idOrdering: \"monotonic\""),
        "unexpected yaml:\n{}",
        emitted.yaml
    );
    assert!(emitted.yaml.contains("lastEventIdReconnect: true"));
    assert!(
        emitted.yaml.contains("comment: ': ping'") || emitted.yaml.contains("comment: \": ping\""),
        "unexpected yaml:\n{}",
        emitted.yaml
    );

    let spec_path = dir.join("openapi.yaml");
    let ev_path = dir.join("evidence.json");
    fs::write(&spec_path, &emitted.yaml).expect("write openapi.yaml");
    fs::write(&ev_path, &emitted.evidence_json).expect("write evidence.json");

    let out = run_nasca(
        &dir,
        &[
            "--json",
            "verify",
            "--spec",
            spec_path.to_str().expect("utf8"),
            "--evidence",
            ev_path.to_str().expect("utf8"),
            "--strict",
        ],
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "standalone verify --strict failed:\nstdout: {stdout}\nstderr: {stderr}"
    );
    let report: Value = serde_json::from_str(&stdout).expect("parse verify report");
    assert_eq!(report["stale"].as_array().map(Vec::len), Some(0));
    assert_eq!(report["missing_evidence"].as_array().map(Vec::len), Some(0));
    assert_eq!(report["orphan_evidence"].as_array().map(Vec::len), Some(0));
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 3. Fingerprint / PortGate SSE drift & prose invariance
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn sse_spec_json(
    description: &str,
    ev_desc: &str,
    id_ordering: &str,
    reconnect: bool,
    heartbeat: Option<&str>,
    include_done: bool,
    done_terminal: bool,
    progress_reset: bool,
    progress_schema: Value,
) -> Value {
    let mut events = serde_json::Map::new();
    events.insert(
        "progress".to_owned(),
        serde_json::json!({
            "schema": progress_schema,
            "reset": progress_reset,
            "description": ev_desc
        }),
    );
    if include_done {
        events.insert(
            "done".to_owned(),
            serde_json::json!({
                "terminal": done_terminal,
                "description": "stream complete"
            }),
        );
    }
    let mut sse = serde_json::json!({
        "idOrdering": id_ordering,
        "lastEventIdReconnect": reconnect,
        "description": description,
        "events": events
    });
    if let Some(comment) = heartbeat {
        sse.as_object_mut().expect("object").insert(
            "heartbeat".to_owned(),
            serde_json::json!({ "comment": comment }),
        );
    }
    serde_json::json!({
        "openapi": "3.1.0",
        "info": { "title": "SSE", "version": "1.0.0" },
        "paths": {
            "/events": {
                "get": {
                    "responses": {
                        "200": {
                            "description": "OK",
                            "content": { "text/event-stream": {} },
                            "x-nasca-sse": sse
                        }
                    }
                }
            }
        }
    })
}

#[test]
fn fingerprint_detects_all_sse_drift_and_ignores_prose() {
    let base_schema = serde_json::json!({ "$ref": "#/components/schemas/Progress" });
    let base = fingerprint(&sse_spec_json(
        "v1 desc",
        "ev v1",
        "monotonic",
        true,
        Some(": ping"),
        true,
        true,
        false,
        base_schema.clone(),
    ));

    // Prose-only edit produces ZERO deltas.
    let prose_only = fingerprint(&sse_spec_json(
        "v2 totally rewritten prose",
        "different event prose",
        "monotonic",
        true,
        Some(": ping"),
        true,
        true,
        false,
        base_schema.clone(),
    ));
    assert_eq!(diff_fingerprints(&base, &prose_only), Vec::new());

    // Dropped event.
    let dropped_done = fingerprint(&sse_spec_json(
        "v1 desc",
        "ev v1",
        "monotonic",
        true,
        Some(": ping"),
        false,
        true,
        false,
        base_schema.clone(),
    ));
    assert!(
        diff_fingerprints(&base, &dropped_done)
            .iter()
            .any(|d| d.kind == "sse_event_removed")
    );

    // Payload schema change.
    let schema_changed = fingerprint(&sse_spec_json(
        "v1 desc",
        "ev v1",
        "monotonic",
        true,
        Some(": ping"),
        true,
        true,
        false,
        serde_json::json!({ "$ref": "#/components/schemas/ProgressV2" }),
    ));
    assert!(
        diff_fingerprints(&base, &schema_changed)
            .iter()
            .any(|d| d.kind == "schema_ref_changed")
    );

    // Reconnect flag changed.
    let reconnect_changed = fingerprint(&sse_spec_json(
        "v1 desc",
        "ev v1",
        "monotonic",
        false,
        Some(": ping"),
        true,
        true,
        false,
        base_schema.clone(),
    ));
    assert!(
        diff_fingerprints(&base, &reconnect_changed)
            .iter()
            .any(|d| d.kind == "sse_reconnect_changed")
    );

    // Terminal flag changed.
    let terminal_changed = fingerprint(&sse_spec_json(
        "v1 desc",
        "ev v1",
        "monotonic",
        true,
        Some(": ping"),
        true,
        false,
        false,
        base_schema.clone(),
    ));
    assert!(
        diff_fingerprints(&base, &terminal_changed)
            .iter()
            .any(|d| d.kind == "sse_event_terminal_changed")
    );

    // Reset flag changed.
    let reset_changed = fingerprint(&sse_spec_json(
        "v1 desc",
        "ev v1",
        "monotonic",
        true,
        Some(": ping"),
        true,
        true,
        true,
        base_schema.clone(),
    ));
    assert!(
        diff_fingerprints(&base, &reset_changed)
            .iter()
            .any(|d| d.kind == "sse_event_reset_changed")
    );

    // Heartbeat changed & removed.
    let hb_changed = fingerprint(&sse_spec_json(
        "v1 desc",
        "ev v1",
        "monotonic",
        true,
        Some(": keepalive"),
        true,
        true,
        false,
        base_schema.clone(),
    ));
    assert!(
        diff_fingerprints(&base, &hb_changed)
            .iter()
            .any(|d| d.kind == "sse_heartbeat_changed")
    );
    let hb_removed = fingerprint(&sse_spec_json(
        "v1 desc",
        "ev v1",
        "monotonic",
        true,
        None,
        true,
        true,
        false,
        base_schema.clone(),
    ));
    assert!(
        diff_fingerprints(&base, &hb_removed)
            .iter()
            .any(|d| d.kind == "sse_heartbeat_removed")
    );

    // ID ordering changed.
    let ordering_changed = fingerprint(&sse_spec_json(
        "v1 desc",
        "ev v1",
        "none",
        true,
        Some(": ping"),
        true,
        true,
        false,
        base_schema,
    ));
    assert!(
        diff_fingerprints(&base, &ordering_changed)
            .iter()
            .any(|d| d.kind == "sse_id_ordering_changed")
    );
}
