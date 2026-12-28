//! Tests for the Blood discovery adapter (`nasca discover` support for
//! `RouterBuilder`, `@derive(http.Api)`, and `@derive(std.Json)` schemas,
//! issue #212).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use nasca::adapters::{
    AdapterRegistry, BloodAdapter, DiscoverOptions, FrameworkAdapter, REASON_TEST_CODE,
    SchemaSelection,
};
use nasca::core::discovery::{DiscoverySource, Method, Transport};
use nasca::core::fragment::{SchemaType, SourceKind};
use nasca::core::lexical::Family;
use nasca::io::citation_reader::{
    AnchorLanguage, MAX_SPAN_LINE_DIFF, operation_anchor_matches_in, strip_comments_in,
};
use serde_json::{Value, json};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// Workspace-confined temporary directory under `scratch/` (never `/tmp`).
struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(label: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("scratch")
            .join("blood_discover_tests")
            .join(format!("{label}-{pid}-{id}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create scratch dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, rel: &str, content: &str) {
        let full = self.0.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(full, content).expect("write file");
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const JOBHOST_ROUTES: &str = r#"namespace keel.host.jobhost

@derive(std.Json)
pub struct JobCreated {
    pub id: str,
}

@derive(std.Json)
pub struct JobState {
    pub id: str,
    pub status: str,
    pub attempt: i64,
    pub progress: str,
}

@derive(std.Json)
pub struct JobAttempt {
    pub id: str,
    pub parent_id: str,
    pub status: str,
    pub attempt: i64,
    pub progress: str,
    pub code: str,
    pub message: str,
    @std.Json(raw: true, omit_empty)
    pub detail: str,
    pub result: str,
}

@derive(Copy, std.arena.Ordinal)
priv enum Route {
    Create,
    Show,
    Delete,
    Attempts,
    Cancel,
    Events,
    Snapshot,
}

priv fn json_line<T: std.Json>(status: u16, value: T) -> http.Response {
    let body = keel.wire.encode_json(value)
    http.Response.text(status, move body).with_content_type("application/json")
}

priv fn handle_create(req: http.Request) -> http.Response {
    json_line(202u16, JobCreated { id: "j1" })
}

priv fn handle_show(id: str) -> http.Response {
    json_line(200u16, JobState {
        id: id,
        status: "running",
        attempt: 1,
        progress: "ok",
    })
}

priv fn handle_attempts(id: str) -> http.Response {
    let chain = []
    let out = chain.map({ r => JobAttempt {
        id: r.id.clone(),
        parent_id: r.parent_id.clone(),
        status: r.state.status.text(),
        attempt: r.attempt,
        progress: r.progress.stage.clone(),
        code: r.state.code.clone(),
        message: r.state.error.clone(),
        detail: r.state.detail.clone(),
        result: "",
    } })
    json_line(200u16, out)
}

priv fn handle_delete(id: str) -> http.Response {
    http.Response.empty(204u16)
}

priv fn handle_cancel(id: str) -> http.Response {
    http.Response.empty(204u16)
}

pub layer Routes.Reactor: http.Exchange {
    fn routes(mut b: http.RouterBuilder) fails { http.RouteConflict } {
        let disk = http.BodyPlan.Worker {}
        b.add_with_plan(.Post, "/jobs", Route.Create.index().to_u32(), disk)?
        b.add(.Get, "/jobs/{id}", Route.Show.index().to_u32())?
        b.add_with_plan(.Delete, "/jobs/{id}", Route.Delete.index().to_u32(), disk)?
        b.add(.Get, "/jobs/{id}/attempts", Route.Attempts.index().to_u32())?
        b.add(.Post, "/jobs/{id}/cancel", Route.Cancel.index().to_u32())?
        b.add(.Get, "/jobs/{id}/events", Route.Events.index().to_u32())?
        b.add(.Get, "/jobs/{id}/events/snapshot", Route.Snapshot.index().to_u32())?
    }

    fn handle(meta: http.RequestMeta, mut req: http.Request, body: http.CompletedBody) -> http.Outcome {
        let id = req.param(0) ?? ""
        let start = match Route.of(req.route_id.to_u64()) {
            .Show => return .Reply(handle_show(id) catch { r => refuse(r) })
            .Attempts => return .Reply(handle_attempts(id) catch { r => refuse(r) })
            .Cancel => return .Reply(handle_cancel(id) catch { r => refuse(r) })
            .Create | .Delete => return http.WorkerHandler.handle(meta, mut req, body)
            .Events => keel.stream.cursor(req.header("Last-Event-ID"))
            .Snapshot => .Snapshot
        }
        .Pull { head, flight: http.FlightId.new(0) }
    }
}

pub layer Routes.Disk: http.WorkerHandler {
    fn handle(_meta: http.RequestMeta, mut req: http.Request, _body: http.CompletedBody) -> http.Outcome {
        let id = req.param(0) ?? ""
        .Reply(match Route.of(req.route_id.to_u64()) {
            .Create => handle_create(req) catch { r => refuse(r) }
            .Delete => handle_delete(id) catch { r => refuse(r) }
            .Show | .Attempts | .Cancel | .Events | .Snapshot => http.Response.status(500u16)
        })
    }
}
"#;

const GATEHOST_MAIN: &str = r#"namespace keel.host.gatehost

@derive(std.Json)
pub struct Health {
    pub status: str,
}

@derive(std.Json)
pub struct JobCreated {
    pub id: str,
}

@derive(std.Json)
pub struct JobState {
    pub id: str,
    pub status: str,
}

@derive(http.Api)
pub service GateApi {
    @http.get(path: "/healthz")
    fn healthz() -> http.Response

    @http.post(path: "/jobs", status: 202)
    @http.request(req)
    fn create(req: http.Request) -> http.Response

    @http.get(path: "/jobs/{id}")
    fn show(id: str) -> http.Response
}

pub layer GateApiLive(rule: keel.gate.Rule): GateApi needs { keel.gate.http.Limiter } {
    fn healthz() -> http.Response {
        json_line(200u16, Health { status: "ok" })
    }

    fn create(req: http.Request) -> http.Response {
        json_line(202u16, JobCreated { id: "g1" })
    }

    fn show(id: str) -> http.Response {
        json_line(200u16, JobState { id: id.clone(), status: "queued" })
    }
}
"#;

const WIRE_ERROR: &str = r#"namespace keel.wire

@derive(Eq, Show)
pub struct Header {
    pub name: str,
    pub value: str,
}

@derive(Eq, Show, std.Json)
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}

@derive(Eq, Show, std.Json)
pub struct ErrorBody {
    pub code: str,
    pub message: str,
    @std.Json(raw: true, omit_empty)
    pub detail: str = "",
}

@derive(Copy, Eq, Show, std.Json)
pub struct RetryDetail {
    pub retry_after_seconds: u64,
}
"#;

const WIRE_EVENT: &str = r#"namespace keel.wire

@derive(Eq, Show, std.Json)
pub struct ProgressEvent {
    pub job_id: str,
    pub stage: str,
    @std.Json(omit_empty)
    pub current: Option<i64> = .None,
    @std.Json(omit_empty)
    pub total: Option<i64> = .None,
    @std.Json(raw: true, omit_empty)
    pub detail: str = "",
    @std.Json(rename: "event_tags")
    pub tags: Vec<str>,
    @std.Json(skip)
    pub internal: str = "",
    pub nested: ErrorEnvelope,
    @std.Json(name = "opt_detail")
    pub opt_detail: Option<RetryDetail> = .None,
}
"#;

fn assert_all_operation_anchors_valid(discovery: &nasca::adapters::AdapterDiscovery) {
    for route in &discovery.routes {
        let span = route
            .operation_citation
            .end_line
            .saturating_sub(route.operation_citation.start_line);
        assert!(
            span <= MAX_SPAN_LINE_DIFF,
            "route {} {} exceeds span cap: {span}",
            route.method.as_str(),
            route.path
        );
        let stripped = strip_comments_in(
            &route.operation_citation.snippet,
            AnchorLanguage::Other(Family::Blood),
        );
        assert!(
            operation_anchor_matches_in(
                &stripped,
                route.method.as_str(),
                &route.path,
                AnchorLanguage::Other(Family::Blood),
            ),
            "route {} {} failed operation anchor check:\n{}",
            route.method.as_str(),
            route.path,
            route.operation_citation.snippet
        );
    }
}

fn nasca(root: &Path, args: &[&str]) -> Output {
    let tmp = root.join("tmp");
    let _ = fs::create_dir_all(&tmp);
    Command::new(env!("CARGO_BIN_EXE_nasca"))
        .current_dir(root)
        .env("TMPDIR", &tmp)
        .args(args)
        .output()
        .expect("run nasca")
}

#[test]
fn detect_positive_and_negative_cases() {
    let blood_router = ScratchDir::new("detect-router");
    blood_router.write("hosts/jobhost/routes.blood", JOBHOST_ROUTES);
    assert!(BloodAdapter.detect(blood_router.path()));

    let blood_api = ScratchDir::new("detect-api");
    blood_api.write("hosts/gatehost/main.blood", GATEHOST_MAIN);
    assert!(BloodAdapter.detect(blood_api.path()));

    let blood_json_http = ScratchDir::new("detect-json-http");
    blood_json_http.write(
        "pkg/api.blood",
        "@derive(std.Json)\npub struct Item { pub id: str }\nfn f() { http.Response.ok(\"x\") }\n",
    );
    assert!(BloodAdapter.detect(blood_json_http.path()));

    // Non-HTTP Blood package should not false-positive.
    let blood_pure = ScratchDir::new("detect-pure-blood");
    blood_pure.write("pkg/wire/error.blood", WIRE_ERROR);
    assert!(!BloodAdapter.detect(blood_pure.path()));

    // Go repo must not trigger BloodAdapter.
    let go_repo = ScratchDir::new("detect-go");
    go_repo.write("go.mod", "module example.com/svc\n\ngo 1.22\n");
    go_repo.write(
        "main.go",
        "package main\nimport \"net/http\"\nfunc main() { http.HandleFunc(\"GET /x\", nil) }\n",
    );
    assert!(!BloodAdapter.detect(go_repo.path()));

    // Rust repo must not trigger BloodAdapter.
    let rust_repo = ScratchDir::new("detect-rust");
    rust_repo.write(
        "Cargo.toml",
        "[package]\nname = \"svc\"\n[dependencies]\naxum = \"0.7\"\n",
    );
    rust_repo.write("src/main.rs", "use axum::Router;\nfn main() {}\n");
    assert!(!BloodAdapter.detect(rust_repo.path()));

    // Python repo must not trigger BloodAdapter.
    let py_repo = ScratchDir::new("detect-py");
    py_repo.write("app.py", "from fastapi import FastAPI\napp = FastAPI()\n");
    assert!(!BloodAdapter.detect(py_repo.path()));

    // Built-in registry includes `blood`.
    let registry = AdapterRegistry::with_builtin_adapters();
    assert!(registry.adapter_ids().contains(&"blood"));
    assert_eq!(registry.detect_all(blood_router.path()), ["blood"]);
}

#[test]
fn discovers_router_builder_routes_dispatch_and_seeds() {
    let repo = ScratchDir::new("jobhost");
    repo.write("hosts/blood/jobhost/routes.blood", JOBHOST_ROUTES);

    let discovery = BloodAdapter
        .discover(repo.path(), &[])
        .expect("discover jobhost");
    assert_all_operation_anchors_valid(&discovery);
    assert_eq!(discovery.routes.len(), 7, "{:?}", discovery.routes);

    let find = |method: Method, path: &str| {
        discovery
            .routes
            .iter()
            .find(|r| r.method == method && r.path == path)
            .unwrap_or_else(|| panic!("missing route {method:?} {path}"))
    };

    let create = find(Method::Post, "/jobs");
    assert_eq!(create.discovery_source, DiscoverySource::AdapterStatic);
    assert_eq!(create.transport, Transport::Http);
    assert!(
        create.handler_citation.snippet.contains("fn handle_create"),
        "expected handle_create, got:\n{}",
        create.handler_citation.snippet
    );
    assert_eq!(create.schema_seeds, ["JobCreated"]);
    assert!(!create.schema_seed_unknown);

    let show = find(Method::Get, "/jobs/{id}");
    assert!(
        show.handler_citation.snippet.contains("fn handle_show"),
        "got:\n{}",
        show.handler_citation.snippet
    );
    assert_eq!(show.schema_seeds, ["JobState"]);
    assert!(!show.schema_seed_unknown);

    let delete = find(Method::Delete, "/jobs/{id}");
    assert!(
        delete.handler_citation.snippet.contains("fn handle_delete"),
        "got:\n{}",
        delete.handler_citation.snippet
    );
    assert!(delete.schema_seeds.is_empty());
    assert!(!delete.schema_seed_unknown);

    let attempts = find(Method::Get, "/jobs/{id}/attempts");
    assert!(
        attempts
            .handler_citation
            .snippet
            .contains("fn handle_attempts"),
        "got:\n{}",
        attempts.handler_citation.snippet
    );
    assert_eq!(attempts.schema_seeds, ["JobAttempt"]);
    assert!(!attempts.schema_seed_unknown);

    let cancel = find(Method::Post, "/jobs/{id}/cancel");
    assert!(
        cancel.handler_citation.snippet.contains("fn handle_cancel"),
        "got:\n{}",
        cancel.handler_citation.snippet
    );

    let events = find(Method::Get, "/jobs/{id}/events");
    assert!(events.schema_seed_unknown);
    let snapshot = find(Method::Get, "/jobs/{id}/events/snapshot");
    assert!(snapshot.schema_seed_unknown);

    let schema_names: Vec<&str> = discovery.schemas.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(schema_names, ["JobAttempt", "JobCreated", "JobState"]);
    let attempt = discovery
        .schemas
        .iter()
        .find(|s| s.name == "JobAttempt")
        .unwrap();
    assert_eq!(attempt.source_kind, SourceKind::DeterministicStatic);
    assert!(!attempt.property_metadata["detail"].required);
    assert!(attempt.property_metadata["id"].required);
    assert_eq!(
        attempt.property_metadata["attempt"].schema_type,
        SchemaType::Integer
    );
}

#[test]
fn discovers_http_api_service_and_layer_handlers() {
    let repo = ScratchDir::new("gatehost");
    repo.write("hosts/blood/gatehost/main.blood", GATEHOST_MAIN);

    let discovery = BloodAdapter
        .discover(repo.path(), &[])
        .expect("discover gatehost");
    assert_all_operation_anchors_valid(&discovery);
    assert_eq!(discovery.routes.len(), 3);

    let healthz = discovery
        .routes
        .iter()
        .find(|r| r.method == Method::Get && r.path == "/healthz")
        .expect("GET /healthz");
    assert!(healthz.handler_citation.snippet.contains("fn healthz"));
    assert_eq!(healthz.schema_seeds, ["Health"]);

    let create = discovery
        .routes
        .iter()
        .find(|r| r.method == Method::Post && r.path == "/jobs")
        .expect("POST /jobs");
    assert!(create.handler_citation.snippet.contains("fn create"));
    assert_eq!(create.schema_seeds, ["JobCreated"]);

    let show = discovery
        .routes
        .iter()
        .find(|r| r.method == Method::Get && r.path == "/jobs/{id}")
        .expect("GET /jobs/{id}");
    assert!(show.handler_citation.snippet.contains("fn show"));
    assert_eq!(show.schema_seeds, ["JobState"]);
}

#[test]
fn discovers_std_json_schemas_attributes_and_ignores_comments_and_strings() {
    let repo = ScratchDir::new("schemas");
    repo.write("pkg/wire/error.blood", WIRE_ERROR);
    repo.write("pkg/wire/event.blood", WIRE_EVENT);
    repo.write(
        "pkg/wire/fake.blood",
        r#"// @derive(std.Json)
// pub struct Ghost { pub x: str }
fn noise() {
    let s = "@derive(http.Api) pub service Fake { @http.get(path: \"/ghost\") fn g() }"
    let m = r"
@derive(std.Json)
pub struct RawGhost { pub y: i64 }
b.add(.Get, "/raw-ghost", 1)
"
}
"#,
    );

    let discovery = BloodAdapter
        .discover(repo.path(), &[])
        .expect("discover schemas");
    assert!(discovery.routes.is_empty());

    let names: Vec<&str> = discovery.schemas.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        ["ErrorBody", "ErrorEnvelope", "ProgressEvent", "RetryDetail"]
    );
    assert!(!names.contains(&"Header"));
    assert!(!names.contains(&"Ghost"));
    assert!(!names.contains(&"RawGhost"));

    let envelope = discovery
        .schemas
        .iter()
        .find(|s| s.name == "ErrorEnvelope")
        .unwrap();
    let err_prop = &envelope.property_metadata["error"];
    assert_eq!(err_prop.schema_type, SchemaType::Object);
    assert_eq!(err_prop.type_name.as_deref(), Some("ErrorBody"));
    assert_eq!(err_prop.type_refs, ["ErrorBody"]);
    assert!(err_prop.required);

    let err_body = discovery
        .schemas
        .iter()
        .find(|s| s.name == "ErrorBody")
        .unwrap();
    assert!(!err_body.property_metadata["detail"].required);
    assert!(err_body.property_metadata["code"].required);

    let progress = discovery
        .schemas
        .iter()
        .find(|s| s.name == "ProgressEvent")
        .unwrap();
    assert!(!progress.property_metadata.contains_key("internal"));
    assert!(!progress.property_metadata.contains_key("tags"));
    let tags = &progress.property_metadata["event_tags"];
    assert_eq!(tags.rust_name, "tags");
    assert_eq!(tags.wire_name, "event_tags");
    assert_eq!(tags.schema_type, SchemaType::Array);
    assert_eq!(tags.item_type, Some(SchemaType::String));
    assert!(tags.required);

    let current = &progress.property_metadata["current"];
    assert_eq!(current.schema_type, SchemaType::Integer);
    assert!(!current.required);
    assert_eq!(current.nullable, Some(true));

    let opt_detail = &progress.property_metadata["opt_detail"];
    assert_eq!(opt_detail.rust_name, "opt_detail");
    assert_eq!(opt_detail.schema_type, SchemaType::Object);
    assert_eq!(opt_detail.type_name.as_deref(), Some("RetryDetail"));
    assert_eq!(opt_detail.type_refs, ["RetryDetail"]);
    assert!(!opt_detail.required);
    assert_eq!(opt_detail.nullable, Some(true));
}

#[test]
fn excludes_test_files_by_default_and_includes_with_option() {
    let repo = ScratchDir::new("tests-filter");
    repo.write("hosts/app/routes.blood", JOBHOST_ROUTES);
    repo.write(
        "pkg/wire/wire_tests.blood",
        "@derive(std.Json)\npub struct TestOnly { pub id: str }\n",
    );
    repo.write(
        "pkg/wire/other_test.blood",
        "@derive(std.Json)\npub struct TestOnly2 { pub id: str }\n",
    );
    repo.write(
        "tests/harness.blood",
        "@derive(std.Json)\npub struct TestHarness { pub id: str }\n",
    );

    let default = BloodAdapter
        .discover(repo.path(), &[])
        .expect("default discover");
    let default_schemas: Vec<&str> = default.schemas.iter().map(|s| s.name.as_str()).collect();
    assert!(!default_schemas.contains(&"TestOnly"));
    assert!(!default_schemas.contains(&"TestOnly2"));
    assert!(!default_schemas.contains(&"TestHarness"));
    let test_exclusions: Vec<&str> = default
        .exclusions
        .iter()
        .filter(|e| e.reason == REASON_TEST_CODE)
        .map(|e| e.path.as_str())
        .collect();
    assert_eq!(
        test_exclusions,
        [
            "pkg/wire/other_test.blood",
            "pkg/wire/wire_tests.blood",
            "tests/harness.blood"
        ]
    );

    let with_tests = BloodAdapter
        .discover_with_options(
            repo.path(),
            &[],
            DiscoverOptions::new().with_include_tests(true),
        )
        .expect("include tests discover");
    let all_schemas: Vec<&str> = with_tests.schemas.iter().map(|s| s.name.as_str()).collect();
    assert!(all_schemas.contains(&"TestOnly"));
    assert!(all_schemas.contains(&"TestOnly2"));
    assert!(all_schemas.contains(&"TestHarness"));
}

#[test]
fn handles_all_methods_const_paths_and_exclusions() {
    let repo = ScratchDir::new("methods-and-exclusions");
    repo.write(
        "app.blood",
        r#"const ITEMS_PATH: str = "/items"

@derive(http.Api)
pub service Svc {
    @http.get(path = "/a")
    fn a() -> http.Response

    @http.put(status: 200, path: "/b")
    fn b() -> http.Response

    @http.patch(path: "/c")
    fn c() -> http.Response

    @http.delete(path: "/d")
    fn d() -> http.Response

    @http.head(path: "/e")
    fn e() -> http.Response

    @http.options(path: "/f")
    fn f() -> http.Response
}

fn build() {
    let r = http.RouterBuilder.new()
    r.add(.Get, dynamic_path(), 1)?
    r.add(.Post, "/files/{*rest}", 2)?
    r.add(.Get, "/ok", ok_handler)?
}

fn ok_handler() -> http.Response {
    http.Response.empty(200u16)
}
"#,
    );

    let discovery = BloodAdapter.discover(repo.path(), &[]).expect("discover");
    assert_all_operation_anchors_valid(&discovery);

    let methods: Vec<(Method, &str)> = discovery
        .routes
        .iter()
        .map(|r| (r.method, r.path.as_str()))
        .collect();
    assert!(methods.contains(&(Method::Get, "/a")));
    assert!(methods.contains(&(Method::Put, "/b")));
    assert!(methods.contains(&(Method::Patch, "/c")));
    assert!(methods.contains(&(Method::Delete, "/d")));
    assert!(methods.contains(&(Method::Head, "/e")));
    assert!(methods.contains(&(Method::Options, "/f")));
    assert!(methods.contains(&(Method::Get, "/ok")));

    assert!(
        discovery
            .exclusions
            .iter()
            .any(|e| e.reason == "dynamic_url" && e.method == Method::Get)
    );
    assert!(
        discovery
            .exclusions
            .iter()
            .any(|e| e.reason == "unsupported_path_template" && e.path == "/files/{*rest}")
    );
}

#[test]
fn cli_discover_and_port_gate_go_vs_blood() {
    let repo = ScratchDir::new("cli-e2e");
    repo.write("hosts/blood/gatehost/main.blood", GATEHOST_MAIN);
    repo.write("pkg/wire/error.blood", WIRE_ERROR);

    let init = nasca(repo.path(), &["init"]);
    assert!(init.status.success(), "{init:?}");

    // Default reachable-only discovery: Health, JobCreated, JobState reachable;
    // ErrorEnvelope, ErrorBody, RetryDetail unreachable.
    let discover_reachable = nasca(repo.path(), &["discover", "--json"]);
    assert!(
        discover_reachable.status.success(),
        "{discover_reachable:?}"
    );
    let summary: Value = serde_json::from_slice(&discover_reachable.stdout).expect("discover json");
    let adapters = summary["adapters_used"].as_array().expect("adapters_used");
    assert!(adapters.iter().any(|a| a == "blood"), "{summary}");
    assert_eq!(summary["routes_enqueued"], 3, "{summary}");
    assert_eq!(summary["schema_selection"], "reachable", "{summary}");
    assert_eq!(summary["schemas_discovered"], 6, "{summary}");
    assert_eq!(summary["schemas_reachable"], 3, "{summary}");
    assert_eq!(summary["schemas_enqueued"], 3, "{summary}");
    assert_eq!(summary["schemas_parked"], 3, "{summary}");
    assert_eq!(summary["unknown_seed_routes"], json!([]), "{summary}");

    // All-schemas discovery includes unused wire schemas too.
    let repo_all = ScratchDir::new("cli-e2e-all");
    repo_all.write("hosts/blood/gatehost/main.blood", GATEHOST_MAIN);
    repo_all.write("pkg/wire/error.blood", WIRE_ERROR);
    assert!(nasca(repo_all.path(), &["init"]).status.success());
    let discover_all = nasca(repo_all.path(), &["discover", "--schemas", "all", "--json"]);
    assert!(discover_all.status.success(), "{discover_all:?}");
    let all_summary: Value = serde_json::from_slice(&discover_all.stdout).expect("all json");
    assert_eq!(all_summary["schema_selection"], "all", "{all_summary}");
    assert_eq!(all_summary["schemas_discovered"], 6, "{all_summary}");
    assert_eq!(all_summary["schemas_enqueued"], 6, "{all_summary}");
    assert_eq!(all_summary["schemas_parked"], 0, "{all_summary}");
    assert_eq!(
        SchemaSelection::parse("reachable"),
        Some(SchemaSelection::Reachable)
    );

    // Compare discovered Go vs Blood schemas with `nasca changes --profile port`
    // using `schema_ref` generated directly from each adapter's discovery output.
    let go_repo = ScratchDir::new("cli-e2e-go");
    go_repo.write("go.mod", "module example.com/gate\n\ngo 1.22\n");
    go_repo.write(
        "main.go",
        r#"package main

import "net/http"

type JobState struct {
	ID     string `json:"id"`
	Status string `json:"status"`
}

func show(w http.ResponseWriter, r *http.Request) {}

func main() {
	mux := http.NewServeMux()
	mux.HandleFunc("GET /jobs/{id}", show)
	_ = mux
}
"#,
    );
    let go_disc = nasca::adapters::GoAdapter
        .discover(go_repo.path(), &[])
        .expect("go discover");
    let blood_disc = BloodAdapter
        .discover(repo.path(), &[])
        .expect("blood discover");

    let build_spec = |disc: &nasca::adapters::AdapterDiscovery, schema_name: &str| {
        let schema = disc
            .schemas
            .iter()
            .find(|s| s.name == schema_name)
            .unwrap_or_else(|| panic!("missing schema {schema_name}"));
        let mut props = serde_json::Map::new();
        let mut required = Vec::new();
        for (wire, meta) in &schema.property_metadata {
            props.insert(wire.clone(), json!({ "type": meta.schema_type.as_str() }));
            if meta.required {
                required.push(json!(wire));
            }
        }
        required.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        json!({
            "openapi": "3.1.0",
            "info": { "title": "gate", "version": "0.1.0" },
            "paths": {
                "/jobs/{id}": {
                    "get": {
                        "parameters": [{
                            "name": "id",
                            "in": "path",
                            "required": true,
                            "schema": { "type": "string" }
                        }],
                        "responses": {
                            "200": {
                                "description": "ok",
                                "content": {
                                    "application/json": {
                                        "schema": {
                                            "$ref": format!("#/components/schemas/{schema_name}")
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            },
            "components": {
                "schemas": {
                    schema_name: {
                        "type": "object",
                        "required": required,
                        "properties": props
                    }
                }
            }
        })
    };

    let spec_go = repo.path().join("go.yaml");
    let spec_blood = repo.path().join("blood.yaml");
    let go_spec = build_spec(&go_disc, "JobState");
    let blood_spec = build_spec(&blood_disc, "JobState");
    assert_eq!(
        go_spec["paths"]["/jobs/{id}"]["get"]["responses"]["200"]["content"]["application/json"]["schema"]
            ["$ref"],
        blood_spec["paths"]["/jobs/{id}"]["get"]["responses"]["200"]["content"]["application/json"]
            ["schema"]["$ref"]
    );
    fs::write(&spec_go, serde_yaml_ng::to_string(&go_spec).unwrap()).expect("write go.yaml");
    fs::write(&spec_blood, serde_yaml_ng::to_string(&blood_spec).unwrap())
        .expect("write blood.yaml");

    let changes = nasca(
        repo.path(),
        &[
            "changes",
            "--profile",
            "port",
            "--skip-evidence",
            "--spec-a",
            spec_go.to_str().unwrap(),
            "--spec-b",
            spec_blood.to_str().unwrap(),
            "--json",
        ],
    );
    assert!(changes.status.success(), "{changes:?}");
    let report: Value = serde_json::from_slice(&changes.stdout).expect("changes json");
    assert_eq!(report["profile"], "port", "{report}");
    assert_eq!(report["summary"]["breaking"], 0, "{report}");
    assert_eq!(report["port_gate"]["passed"], true, "{report}");
}
