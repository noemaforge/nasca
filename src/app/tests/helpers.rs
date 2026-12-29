use super::*;

pub(super) const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.8"
serde = { version = "1", features = ["derive"] }
"#;

pub(super) const AXUM_SOURCE: &str = r#"use axum::{Router, routing::get};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(get_runs))
        .route_service("/operator", ServeFile::new("operator.html"))
}

async fn get_runs() -> axum::Json<RunSummary> {
    todo!()
}
"#;

pub(super) const AXUM_MULTI_SOURCE: &str = r#"use axum::{Router, routing::get};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/a", get(get_a))
        .route("/api/b", get(get_b))
}

async fn get_a() -> axum::Json<RunSummary> {
    todo!()
}

async fn get_b() -> axum::Json<RunSummary> {
    todo!()
}
"#;

pub(super) const PYTHON_HA_SOURCE: &str = r#"from typing import TypedDict

from homeassistant.components.http import HomeAssistantView


class RunSummary(TypedDict):
    id: str


class ApiStatusView(HomeAssistantView):
    url = "/api/status"
    name = "api:status"
    requires_auth = False

    async def get(self, request):
        return self.json({"message": "ok"})
"#;

pub(super) fn write_repo(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempdir().expect("tempdir");
    for (rel, content) in files {
        let path = dir.path().join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, content).expect("write fixture");
    }
    let root = dir.path().to_path_buf();
    (dir, root)
}

pub(super) fn axum_repo() -> (tempfile::TempDir, PathBuf) {
    write_repo(&[("Cargo.toml", AXUM_CARGO), ("src/server.rs", AXUM_SOURCE)])
}

pub(super) fn python_ha_repo() -> (tempfile::TempDir, PathBuf) {
    write_repo(&[("homeassistant/components/api/views.py", PYTHON_HA_SOURCE)])
}

pub(super) const FASTAPI_SOURCE: &str = r#"from fastapi import FastAPI

__version__ = "0.5.0"

app = FastAPI(title="Poocha API", version=__version__)


@app.get("/")
async def root() -> dict:
    return {}


@app.get("/internal", include_in_schema=False)
async def internal() -> dict:
    return {}
"#;

pub(super) fn fastapi_repo() -> (tempfile::TempDir, PathBuf) {
    write_repo(&[("proxy/app.py", FASTAPI_SOURCE)])
}

pub(super) fn span(file: &str, line: u32, snippet: &str) -> SourceSpan {
    SourceSpan {
        file: file.to_owned(),
        start_line: line,
        end_line: line,
        snippet: snippet.to_owned(),
    }
}

pub(super) fn schema_input(name: &str, line: u32) -> SchemaTaskInput {
    SchemaTaskInput::new(
        name,
        SourceKind::DeterministicStatic,
        span("sim/src/domain.rs", line, "pub struct RunSummary {"),
    )
    .with_property_span(
        "id",
        span("sim/src/domain.rs", line + 1, "    pub id: String,"),
    )
}

pub(super) fn route_input(method: Method, path: &str) -> RouteTaskInput {
    RouteTaskInput::new(
        method,
        path,
        Transport::Http,
        DiscoverySource::AdapterStatic,
        span(
            "sim/src/server.rs",
            334,
            ".route(\"/api/runs\", get(get_runs).post(post_run))",
        ),
        Some(span(
            "sim/src/server.rs",
            480,
            "async fn post_run(Json(req): Json<CreateRunRequest>) -> Json<RunSummary>",
        )),
    )
    .with_nearby_schema_span(
        "CreateRunRequest",
        span(
            "sim/src/domain.rs",
            90,
            "pub struct CreateRunRequest { pub seed: u64 }",
        ),
    )
}

pub(super) fn schema_index() -> Vec<SchemaIndexEntry> {
    vec![
        SchemaIndexEntry::new("CreateRunRequest")
            .with_task_id("schema:CreateRunRequest")
            .with_citation(span(
                "sim/src/domain.rs",
                90,
                "pub struct CreateRunRequest { pub seed: u64 }",
            ))
            .with_source_kind(SourceKind::DeterministicStatic),
        SchemaIndexEntry::new("RunSummary")
            .with_task_id("schema:RunSummary")
            .with_citation(span("sim/src/domain.rs", 120, "pub struct RunSummary {"))
            .with_source_kind(SourceKind::DeterministicStatic),
    ]
}

pub(super) fn schema_evidence_with_kept(name: &str, kept: &[&str]) -> String {
    serde_json::to_string(&FragmentEvidence {
        task_id: format!("schema:{name}"),
        kind: "schema".to_owned(),
        target_key: name.to_owned(),
        kept: kept
            .iter()
            .map(|pointer| KeptElementRecord {
                pointer: (*pointer).to_owned(),
                element_kind: "requestField".to_owned(),
                evidence: "static".to_owned(),
                citation: None,
                gate_verified: false,
                depends_on: Vec::new(),
                dependency_status: None,
            })
            .collect(),
    })
    .expect("evidence json")
}

/// Make a git command independent of the developer's machine: no system
/// or global config (so no global `core.excludesFile`, hooks or signing),
/// a `HOME`/`XDG_CONFIG_HOME` that does not exist, and no inherited
/// `GIT_*` variables (`GIT_DIR`, `GIT_INDEX_FILE`, ... set when tests run
/// from a git hook). `GIT_CEILING_DIRECTORIES` is set to the system temp
/// dir, so a temp-dir "repository" that was never `git init`ed is not
/// mistaken for part of a work tree enclosing `$TMPDIR` (and init never
/// appends `.nasca/` to that outer repository's exclude file). Applied
/// per command, never to the test process. Product git calls
/// ([`git_command`]) also go through this in tests.
pub(in crate::app) fn hermetic_git_env(command: &mut Command) {
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    let home = std::env::temp_dir().join(format!(
        "nasca-test-git-home-{}-does-not-exist",
        std::process::id()
    ));
    let temp = std::env::temp_dir();
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
        .env(
            "GIT_CEILING_DIRECTORIES",
            fs::canonicalize(&temp).unwrap_or(temp),
        )
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"));
}

/// Whether a `git` executable is available. Git tests skip (loudly) only
/// when it is not; any other git failure fails the test.
pub(super) fn git_available() -> bool {
    let mut command = Command::new("git");
    command.arg("--version");
    hermetic_git_env(&mut command);
    let ok = command.output().is_ok_and(|output| output.status.success());
    if !ok {
        eprintln!("skipping: git is not available");
    }
    ok
}

/// Run hermetic `git -C dir ARGS`; `None` when the command fails.
pub(super) fn try_git_in(dir: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
        .args(args)
        .stdin(std::process::Stdio::null());
    hermetic_git_env(&mut command);
    let output = command.output().expect("spawn git");
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Run hermetic `git -C dir ARGS` and panic if it fails.
pub(super) fn git_in(dir: &Path, args: &[&str]) -> String {
    try_git_in(dir, args).unwrap_or_else(|| panic!("git {args:?} failed in {}", dir.display()))
}

/// A git repo with one commit, or `None` when git is not installed.
pub(super) fn committed_git_repo() -> Option<(tempfile::TempDir, PathBuf)> {
    if !git_available() {
        return None;
    }
    let (dir, repo) = axum_repo();
    git_in(&repo, &["init", "-q"]);
    git_in(&repo, &["add", "-A"]);
    git_in(&repo, &["commit", "-q", "-m", "initial"]);
    Some((dir, repo))
}

pub(super) fn count_pattern_lines(path: &Path) -> usize {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|line| line.trim() == ".nasca/")
        .count()
}

/// A git repo whose `.nasca/` is not yet ignored, plus a directory
/// outside it for symlink targets.
#[cfg(unix)]
pub(super) fn repo_with_outside_dir() -> Option<(tempfile::TempDir, PathBuf, PathBuf)> {
    let (dir, repo) = committed_git_repo()?;
    fs::create_dir_all(repo.join(".nasca")).expect("mkdir .nasca");
    assert!(try_git_in(&repo, &["check-ignore", "-q", ".nasca/"]).is_none());
    let outside = dir.path().join("outside");
    fs::create_dir_all(&outside).expect("mkdir outside");
    Some((dir, repo, outside))
}

pub(super) const T43_AXUM_SOURCE: &str = r#"use axum::{Router, routing::get, Json};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
    pub seed: u64,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(get_runs))
}

async fn get_runs() -> Json<RunSummary> {
    let summary = RunSummary { id: "run".to_owned(), seed: 7 };
    let ok = true;
    match summary.id.as_str() {
        "X-Request-Id": {}
        _ => {}
    }
    let limit = 10u64;
    let tags = vec!["a"];
    let value = 1u64;
    let created: u16 = 201;
    Json(summary)
}

fn require_write_gate() -> bool {
    true
}

// .route("/api/runs", get(get_runs))
// pub seed: u64,
"#;

pub(super) const T43_PYTHON_SOURCE: &str = r#"from typing import TypedDict

from homeassistant.components.http import HomeAssistantView


class RunSummary(TypedDict):
    id: str


class ApiStatusView(HomeAssistantView):
    url = "/api/status"
    name = "api:status"
    requires_auth = True

    async def get(self, request):
        # return self.json({"message": "ok"})
        return self.json({"message": "ok"})
"#;

pub(super) const T43_UNSUPPORTED_SOURCE: &str = r#"pub fn register() {
    let router = make();
    router.route("/api/runs", get(get_runs));
    let summary = 1;
    let response = Json(summary);
}
"#;

pub(super) fn cite_in_source(source: &str, file: &str, needle: &str) -> Citation {
    let matches: Vec<(usize, &str)> = source
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(needle))
        .map(|(index, line)| (index + 1, line))
        .collect();
    assert_eq!(
        matches.len(),
        1,
        "expected one fixture line containing {needle:?} in {file}, got {matches:?}"
    );
    let (line, snippet) = matches[0];
    Citation {
        file: file.to_owned(),
        start_line: line as u32,
        end_line: line as u32,
        snippet: snippet.to_owned(),
    }
}

pub(super) fn cite_t43(file: &str, needle: &str) -> Citation {
    cite_in_source(T43_AXUM_SOURCE, file, needle)
}

pub(super) fn cite_t43_python(file: &str, needle: &str) -> Citation {
    cite_in_source(T43_PYTHON_SOURCE, file, needle)
}

pub(super) fn t43_axum_repo() -> (tempfile::TempDir, PathBuf) {
    write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", T43_AXUM_SOURCE),
    ])
}

pub(super) fn t43_schema_fragment() -> SchemaFragment {
    SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation: cite_t43("src/server.rs", "pub struct RunSummary {"),
        description: Some("Summary metadata for a simulation run.".to_owned()),
        properties: BTreeMap::from([
            (
                "id".to_owned(),
                PropertyDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    pattern: None,
                    nullable: false,
                    schema_type: SchemaType::String,
                    format: None,
                    schema_ref: None,
                    required: true,
                    citation: cite_t43("src/server.rs", "pub id: String,"),
                    description: Some("Run identifier.".to_owned()),
                    properties: BTreeMap::new(),
                    items: None,
                },
            ),
            (
                "seed".to_owned(),
                PropertyDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    pattern: None,
                    nullable: false,
                    schema_type: SchemaType::Integer,
                    format: None,
                    schema_ref: None,
                    required: true,
                    citation: cite_t43("src/server.rs", "    pub seed: u64,"),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                },
            ),
        ]),
    }
}

pub(super) fn t43_response(status: &str, citation: Citation) -> (String, ResponseDraft) {
    (
        status.to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: None,
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation,
            description: None,
            sse: None,
        },
    )
}

pub(super) fn t43_minimal_route(
    operation_citation: Citation,
    response_citation: Citation,
) -> RouteFragment {
    RouteFragment {
        task_id: "route:GET /api/runs".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/api/runs".to_owned(),
        transport: Transport::Http,
        operation_citation,
        handler_citation: cite_t43("src/server.rs", "async fn get_runs()"),
        summary: None,
        description: None,
        security: None,
        parameters: Vec::new(),
        request_body: None,
        responses: BTreeMap::from([t43_response("200", response_citation)]),
        security_alternatives: Vec::new(),
    }
}

pub(super) fn t43_full_route() -> RouteFragment {
    let mut headers = BTreeMap::new();
    headers.insert(
        "X-Request-Id".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::String,
            format: None,
            schema_ref: None,
            required: false,
            citation: cite_t43("src/server.rs", "\"X-Request-Id\": {}"),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        },
    );
    let mut responses = BTreeMap::new();
    responses.insert(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: Some("RunSummary".to_owned()),
            properties: BTreeMap::new(),
            headers,
            citation: cite_t43("src/server.rs", "Json(summary)"),
            description: Some("Run list.".to_owned()),
            sse: None,
        },
    );
    RouteFragment {
        task_id: "route:GET /api/runs".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/api/runs".to_owned(),
        transport: Transport::Http,
        operation_citation: cite_t43("src/server.rs", "        .route(\"/api/runs\""),
        handler_citation: cite_t43("src/server.rs", "async fn get_runs()"),
        summary: Some("List runs.".to_owned()),
        description: Some("Returns all runs.".to_owned()),
        security: Some(SecurityDraft {
            scheme: "bearer".to_owned(),
            name: "operatorPasscode".to_owned(),
            header_name: None,
            citation: cite_t43("src/server.rs", "fn require_write_gate()"),
            location: None,
            cookie_name: None,
        }),
        parameters: vec![ParameterDraft {
            constraints: crate::core::fragment::Constraints::default(),
            name: "limit".to_owned(),
            location: ParameterLocation::Query,
            required: false,
            schema_type: SchemaType::Integer,
            format: None,
            pattern: None,
            citation: cite_t43("src/server.rs", "let limit = 10u64;"),
            description: Some("Page size.".to_owned()),
        }],
        request_body: Some(RequestBodyDraft {
            items: None,
            content_type: "application/json".to_owned(),
            required: false,
            schema_ref: Some("RunSummary".to_owned()),
            properties: BTreeMap::new(),
            citation: cite_t43("src/server.rs", "async fn get_runs() -> Json<RunSummary> {"),
            description: Some("Run request.".to_owned()),
        }),
        responses,
        security_alternatives: Vec::new(),
    }
}

pub(super) fn assert_conservation(result: &SubmitResult) {
    assert_eq!(
        result.proposed,
        result.kept + result.dropped,
        "proposed == kept + dropped for {result:?}"
    );
    assert_eq!(result.kept, result.kept_elements.len());
    assert_eq!(result.dropped, result.drops.len());
}

pub(super) fn submit_t43_schema_and_route(app: &mut App) -> (SubmitResult, SubmitResult) {
    let schema_batch = app
        .next(Some(TaskKind::Schema), 10)
        .expect("claim schema task");
    assert_eq!(schema_batch.tasks.len(), 1);
    let schema_fragment = DraftFragment::Schema(t43_schema_fragment());
    let schema_result = app
        .submit_fragment(&schema_batch.claim_id, &schema_fragment)
        .expect("submit schema");

    let route_batch = app
        .next(Some(TaskKind::Route), 10)
        .expect("claim route task");
    assert_eq!(route_batch.tasks.len(), 1);
    let route_fragment = DraftFragment::Route(Box::new(t43_full_route()));
    let route_result = app
        .submit_fragment(&route_batch.claim_id, &route_fragment)
        .expect("submit route");
    (schema_result, route_result)
}

pub(super) fn t43_mismatched_schema_fragment() -> SchemaFragment {
    let mut schema = t43_schema_fragment();
    schema
        .properties
        .get_mut("seed")
        .expect("seed property")
        .schema_type = SchemaType::String;
    schema
}

pub(super) const RENAME_ALL_AXUM_SOURCE: &str = r#"use axum::{Router, routing::get, Json};
use serde::Serialize;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub run_id: String,
    pub seed: u64,
}

pub fn build() -> Router {
    Router::new().route("/api/runs", get(get_runs))
}

async fn get_runs() -> Json<RunSummary> {
    Json(RunSummary { run_id: "run".to_owned(), seed: 7 })
}
"#;

pub(super) fn rename_all_axum_repo() -> (tempfile::TempDir, PathBuf) {
    write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", RENAME_ALL_AXUM_SOURCE),
    ])
}

pub(super) fn force_llm_draft_and_claim_schema(app: &mut App, task_id: &str) -> ClaimPayload {
    let task = app
        .store()
        .expect("store")
        .get_task(task_id)
        .expect("get task")
        .expect("task row");
    let mut payload = TaskPayload::from_json(task.payload_json.as_deref().expect("payload_json"))
        .expect("parse task payload");
    let TaskPayload::Schema(schema_payload) = &mut payload else {
        panic!("expected schema task payload");
    };
    schema_payload.source_kind = SourceKind::LlmDraft;
    let mut updated = task;
    updated.payload_json = Some(payload.to_json().expect("serialize payload"));
    app.store_mut()
        .expect("store")
        .enqueue_task(&updated)
        .expect("update task payload");
    let batch = app.next(Some(TaskKind::Schema), 10).expect("claim schema");
    batch
        .tasks
        .into_iter()
        .find(|claim| claim.task_id == task_id)
        .expect("claimed schema task")
}
