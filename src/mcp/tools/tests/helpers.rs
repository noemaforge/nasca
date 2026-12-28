use super::*;

pub(super) const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.8"
serde = { version = "1", features = ["derive"] }
"#;

pub(super) const AXUM_SOURCE: &str = r#"use axum::{Router, routing::get, Json};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
    pub seed: u64,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(get_runs))
        .route_service("/operator", ServeFile::new("operator.html"))
}

async fn get_runs() -> Json<RunSummary> {
    let summary = RunSummary { id: "run".to_owned(), seed: 7 };
    Json(summary)
}
"#;

pub(super) const REGISTER_SOURCE: &str = r#"pub struct Note {
    pub id: String,
}

pub fn register() {
    let router = make();
    router.route("/api/notes", get(list_notes));
    router.route("/api/tags", get(list_tags));
}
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

pub(super) fn find_line(source: &str, needle: &str) -> (u32, String) {
    let matches: Vec<(u32, String)> = source
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(needle))
        .map(|(index, line)| (index as u32 + 1, line.to_owned()))
        .collect();
    assert_eq!(matches.len(), 1, "expected one fixture line for {needle:?}");
    matches[0].clone()
}

pub(super) fn citation_json(source: &str, file: &str, needle: &str) -> Value {
    let (line, snippet) = find_line(source, needle);
    json!({
        "file": file,
        "start_line": line,
        "end_line": line,
        "snippet": snippet,
    })
}

pub(super) fn minimal_schema_fragment(source: &str) -> Value {
    json!({
        "kind": "schema",
        "task_id": "schema:RunSummary",
        "name": "RunSummary",
        "source_kind": "deterministic_static",
        "citation": citation_json(source, "src/server.rs", "pub struct RunSummary {"),
        "properties": {},
    })
}

pub(super) fn mcp_git_available() -> bool {
    let mut command = Command::new("git");
    command.arg("--version").stdin(Stdio::null());
    hermetic_mcp_git(&mut command);
    command.output().is_ok_and(|out| out.status.success())
}

pub(super) fn hermetic_mcp_git(command: &mut Command) {
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    let home = std::env::temp_dir().join(format!(
        "nasca-mcp-test-git-home-{}-does-not-exist",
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

pub(super) fn mcp_git(repo: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(repo)
        .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
        .args(args)
        .stdin(Stdio::null());
    hermetic_mcp_git(&mut command);
    let output = command.output().expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

pub(super) fn mcp_git_commit(repo: &Path, message: &str) -> String {
    mcp_git(repo, &["add", "-A"]);
    mcp_git(repo, &["commit", "-q", "-m", message]);
    mcp_git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

/// Initialize + discover + submit the fixture schema and route so query
/// tools have kept evidence to read.
pub(super) fn seed_query_workspace(repo: &Path) {
    run_init(repo, &InitArgs::default()).expect("init");
    run_discover(repo, &DiscoverArgs::default()).expect("discover");
    let schema_batch = run_next(repo, &NextArgs::default()).expect("claim schema");
    assert_eq!(schema_batch.tasks[0].task_id, "schema:RunSummary");
    run_submit(
        repo,
        &SubmitArgs {
            claim_id: schema_batch.claim_id,
            fragment: minimal_schema_fragment(AXUM_SOURCE),
        },
    )
    .expect("submit schema");
    let route_batch = run_next(repo, &NextArgs::default()).expect("claim route");
    assert_eq!(route_batch.tasks[0].task_id, "route:GET /api/runs");
    let route_fragment = json!({
        "kind": "route",
        "task_id": "route:GET /api/runs",
        "method": "GET",
        "path": "/api/runs",
        "transport": "http",
        "operation_citation": citation_json(AXUM_SOURCE, "src/server.rs", ".route(\"/api/runs\""),
        "handler_citation": citation_json(AXUM_SOURCE, "src/server.rs", "async fn get_runs()"),
        "summary": "List simulation runs",
        "responses": {
            "200": {
                "content_type": "application/json",
                "schema_ref": "RunSummary",
                "citation": citation_json(AXUM_SOURCE, "src/server.rs", "Json(summary)")
            }
        }
    });
    let submitted = run_submit(
        repo,
        &SubmitArgs {
            claim_id: route_batch.claim_id,
            fragment: route_fragment,
        },
    )
    .expect("submit route");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
}
