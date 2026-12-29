//! End-to-end tests for issue #107: `nasca changes` produces an
//! evidence-aware contract change report between two git revisions.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use nasca::app::{
    App, FragmentEvidence, KeptElementRecord, RouteTaskInput, build_route_task,
    verified_fragment_from_draft,
};
use nasca::core::discovery::{DiscoverySource, Method, Transport};
use nasca::core::evidence::{ElementKind, Evidence};
use nasca::core::fragment::{Citation, DraftFragment, ResponseDraft, RouteFragment};
use nasca::io::pointer::{append_token, route_pointer};
use nasca::io::store::{VerifiedFragment, format_timestamp};
use tempfile::tempdir;

use super::helpers::*;

/// Seed a verified route fragment directly through the library, so the
/// assembly-mode test does not have to drive the claim/submit loop.
fn seed_route(repo: &Path) {
    let route_cite = Citation {
        file: "src/server.rs".to_owned(),
        start_line: 5,
        end_line: 5,
        snippet: r#"        .route("/api/runs", get(list_runs))"#.to_owned(),
    };
    let response_cite = Citation {
        file: "src/server.rs".to_owned(),
        start_line: 9,
        end_line: 9,
        snippet: r#"    Json("[]")"#.to_owned(),
    };
    let input = RouteTaskInput::new(
        Method::Get,
        "/api/runs",
        Transport::Http,
        DiscoverySource::AdapterStatic,
        route_cite.clone(),
        Some(route_cite.clone()),
    );
    let task = build_route_task(&input, &[]).expect("build route task");
    let route = RouteFragment {
        task_id: "route:GET /api/runs".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/api/runs".to_owned(),
        transport: Transport::Http,
        operation_citation: route_cite.clone(),
        handler_citation: route_cite.clone(),
        summary: None,
        description: None,
        security: None,
        security_alternatives: Vec::new(),
        parameters: Vec::new(),
        request_body: None,
        responses: std::collections::BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: std::collections::BTreeMap::new(),
                headers: std::collections::BTreeMap::new(),
                citation: response_cite.clone(),
                description: None,
                sse: None,
            },
        )]),
    };
    let draft = DraftFragment::Route(Box::new(route));
    let base = route_pointer("GET", "/api/runs");
    let records = vec![
        KeptElementRecord {
            pointer: base.clone(),
            element_kind: ElementKind::Operation.as_str().to_owned(),
            evidence: Evidence::Cited.as_str(),
            citation: Some(route_cite),
            depends_on: Vec::new(),
            gate_verified: false,
            dependency_status: None,
        },
        KeptElementRecord {
            pointer: append_token(&append_token(&base, "responses"), "200"),
            element_kind: ElementKind::StatusCode.as_str().to_owned(),
            evidence: Evidence::Cited.as_str(),
            citation: Some(response_cite),
            depends_on: Vec::new(),
            gate_verified: false,
            dependency_status: None,
        },
    ];
    let evidence = FragmentEvidence {
        task_id: "route:GET /api/runs".to_owned(),
        kind: "route".to_owned(),
        target_key: "GET /api/runs".to_owned(),
        kept: records.clone(),
    };
    let row: VerifiedFragment = verified_fragment_from_draft(
        &draft,
        serde_json::to_string(&evidence).expect("evidence json"),
        records.len(),
        format_timestamp(1_000),
    )
    .expect("verified fragment");
    let mut app = App::init(repo).expect("init workspace");
    app.store_mut()
        .expect("store")
        .enqueue_task(&task)
        .expect("enqueue route task");
    app.store_mut()
        .expect("store")
        .upsert_verified_fragment(&row)
        .expect("seed verified fragment");
}

#[test]
fn issue107_assembly_mode_compares_workspace_at_both_revisions() {
    if !git_available() {
        eprintln!("skipping issue107 test: git is not available");
        return;
    }
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().to_path_buf();
    fs::write(repo.join("Cargo.toml"), AXUM_CARGO).expect("cargo");
    fs::write(repo.join(".gitignore"), ".nasca/\n.scratch/\n").expect("gitignore");
    fs::create_dir_all(repo.join("src")).expect("src");
    fs::write(repo.join("src/server.rs"), AXUM_SOURCE).expect("source");
    git(&repo, &["init", "-q"]);
    let from = commit(&repo, "base");
    seed_route(&repo);

    // Remove the route from source and commit: assembly at the newer revision
    // can no longer verify the stored operation citation.
    let removed = AXUM_SOURCE
        .replace("        .route(\"/api/runs\", get(list_runs))\n", "")
        .replace(
            "async fn list_runs() -> Json<&'static str> {\n    Json(\"[]\")\n}\n",
            "",
        );
    assert_ne!(removed, AXUM_SOURCE);
    fs::write(repo.join("src/server.rs"), &removed).expect("changed source");
    let to = commit(&repo, "remove route");

    let db_path = repo.join(".nasca/state.db");
    // Downgrade the schema version so an accidental read-write open (which
    // migrates) is visible in the bytes below.
    {
        let conn = rusqlite::Connection::open(&db_path).expect("open workspace db");
        conn.pragma_update(None, "user_version", 4)
            .expect("downgrade schema version");
    }
    let db_before = fs::read(&db_path).expect("read workspace db");
    let wal_before = fs::read(repo.join(".nasca/state.db-wal")).ok();
    let shm_before = fs::read(repo.join(".nasca/state.db-shm")).ok();

    let report = nasca_json(&[
        "changes",
        "--repo",
        repo_str(&repo),
        "--from",
        &from,
        "--to",
        &to,
        "--vimanam",
        NO_VIMANAM,
        "--json",
    ]);
    // The report never opens the real workspace read-write: no migration,
    // WAL checkpoint, or write lock may change its files.
    assert_eq!(fs::read(&db_path).expect("read workspace db"), db_before);
    {
        let conn = rusqlite::Connection::open(&db_path).expect("open workspace db");
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("read schema version");
        assert_eq!(version, 4, "assembly must not migrate the real workspace");
    }
    assert_eq!(fs::read(repo.join(".nasca/state.db-wal")).ok(), wal_before);
    assert_eq!(fs::read(repo.join(".nasca/state.db-shm")).ok(), shm_before);

    assert_eq!(report["sides"]["from"]["source"], "workspace");
    assert_eq!(report["sides"]["to"]["source"], "workspace");
    let removed_change = find(&report, "operation_removed", "/paths/GET ~1api~1runs");
    assert_eq!(removed_change["severity"], "breaking");
    assert_eq!(
        removed_change["evidence_before"]["pointer"],
        "/paths/GET ~1api~1runs"
    );
}

#[test]
fn issue107_spec_path_is_confined_and_must_exist_somewhere() {
    if !git_available() {
        eprintln!("skipping issue107 test: git is not available");
        return;
    }
    let (_dir, repo, from, to) = spec_repo();
    for (spec, expected) in [
        ("/etc/passwd", "invalid_spec_path"),
        ("../openapi.yaml", "invalid_spec_path"),
        ("missing.yaml", "invalid_spec_path"),
    ] {
        let output = nasca(&[
            "changes",
            "--repo",
            repo_str(&repo),
            "--from",
            &from,
            "--to",
            &to,
            "--spec",
            spec,
            "--json",
        ]);
        assert!(!output.status.success(), "{spec:?} unexpectedly succeeded");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(expected),
            "{spec:?}: expected {expected}, got {stderr}"
        );
    }
}

#[cfg(unix)]
#[test]
fn issue107_spec_mode_is_read_only_and_needs_no_scratch() {
    use std::os::unix::fs::PermissionsExt;

    struct RestorePermissions {
        path: PathBuf,
        permissions: fs::Permissions,
    }

    impl Drop for RestorePermissions {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.path, self.permissions.clone());
        }
    }

    if !git_available() {
        eprintln!("skipping issue107 test: git is not available");
        return;
    }
    let (_dir, repo, from, to) = spec_repo();
    let _ = fs::remove_dir_all(repo.join(".scratch"));
    let permissions = fs::metadata(&repo).expect("repo metadata").permissions();
    let mut read_only = permissions.clone();
    read_only.set_mode(0o555);
    fs::set_permissions(&repo, read_only).expect("make repo root read-only");
    let _restore = RestorePermissions {
        path: repo.clone(),
        permissions,
    };

    let report = changes(&repo, &from, &to);
    assert_eq!(report["engine"], "nasca");
    assert!(
        !repo.join(".scratch").exists(),
        "--spec mode must not create scratch state under the repository"
    );
}

#[test]
fn issue107_nested_spec_path_reads_sibling_evidence() {
    if !git_available() {
        eprintln!("skipping issue107 test: git is not available");
        return;
    }
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().to_path_buf();
    fs::create_dir_all(repo.join("api")).expect("api dir");
    git(&repo, &["init", "-q"]);
    fs::write(repo.join("api/openapi.yaml"), BASE_SPEC).expect("spec");
    fs::write(
        repo.join("api/evidence.json"),
        serde_json::to_vec_pretty(&base_evidence()).expect("evidence"),
    )
    .expect("evidence");
    let from = commit(&repo, "base");
    fs::write(repo.join("api/openapi.yaml"), NEW_SPEC).expect("spec");
    fs::write(
        repo.join("api/evidence.json"),
        serde_json::to_vec_pretty(&new_evidence()).expect("evidence"),
    )
    .expect("evidence");
    let to = commit(&repo, "new");

    let report = nasca_json(&[
        "changes",
        "--repo",
        repo_str(&repo),
        "--from",
        &from,
        "--spec",
        "api/openapi.yaml",
        "--vimanam",
        NO_VIMANAM,
        "--json",
    ]);
    // --to defaults to HEAD.
    assert_eq!(report["to"]["commit"], to);
    assert_eq!(report["spec_path"], "api/openapi.yaml");
    assert_eq!(report["sides"]["from"]["source"], "git");
    assert!(
        report["sides"]["from"]["evidence_elements"]
            .as_u64()
            .unwrap_or(0)
            > 0,
        "{report}"
    );
    assert!(
        !report["changes"].as_array().expect("changes").is_empty(),
        "{report}"
    );
}

#[test]
fn issue107_real_vimanam_engine_when_configured() {
    let binary = match std::env::var_os("NASCA_TEST_VIMANAM_BIN") {
        Some(value) if !value.to_string_lossy().trim().is_empty() => PathBuf::from(value),
        _ => {
            eprintln!("skipping real vimanam test: NASCA_TEST_VIMANAM_BIN is not set");
            return;
        }
    };
    if !git_available() {
        eprintln!("skipping issue107 test: git is not available");
        return;
    }
    let (_dir, repo, from, to) = spec_repo();
    let report = nasca_json(&[
        "changes",
        "--repo",
        repo_str(&repo),
        "--from",
        &from,
        "--to",
        &to,
        "--spec",
        "openapi.yaml",
        "--vimanam",
        binary.to_str().expect("utf8 binary path"),
        "--json",
    ]);
    assert_eq!(report["engine"], "vimanam", "{report}");
    assert!(
        report["vimanam_version"]
            .as_str()
            .is_some_and(|version| !version.is_empty()),
        "{report}"
    );
    assert!(
        !report["changes"].as_array().expect("changes").is_empty(),
        "{report}"
    );
    assert!(
        report["changes"]
            .as_array()
            .expect("changes")
            .iter()
            .any(|change| change.get("evidence_before").is_some()
                || change.get("evidence_after").is_some()),
        "expected at least one change joined to evidence: {report}"
    );
}

#[test]
fn standard_profile_report_matches_base_779e0ab_regression_capture() {
    if !git_available() {
        eprintln!("skipping standard report regression capture: git is not available");
        return;
    }
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).expect("repo");
    git(&repo, &["init", "-q"]);
    let base_spec = r##"openapi: "3.1.0"
info:
  title: Users API
  version: "1.0.0"
paths:
  /users:
    get:
      operationId: listUsers
      responses:
        "200":
          description: ok
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/User"
components:
  schemas:
    User:
      type: object
      required: [id, email]
      properties:
        id:
          type: string
        email:
          type: string
"##;
    let base_evidence = r##"{
  "format_version": "1.0",
  "elements": {
    "/paths/GET ~1users": {"evidence": "cited", "citation": {"file": "src/users.rs", "start_line": 10, "end_line": 10}},
    "/components/schemas/User": {"evidence": "static", "citation": {"file": "src/users.rs", "start_line": 4, "end_line": 4}},
    "/components/schemas/User/properties/id": {"evidence": "cited", "citation": {"file": "src/users.rs", "start_line": 5, "end_line": 5}},
    "/components/schemas/User/properties/email": {"evidence": "observed:12", "citation": {"file": "src/users.rs", "start_line": 18, "end_line": 18}}
  }
}
"##;
    let new_spec = r##"openapi: "3.1.0"
info:
  title: Users API
  version: "1.0.0"
paths:
  /users:
    get:
      operationId: listUsers
      responses:
        "200":
          description: ok
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/User"
components:
  schemas:
    User:
      type: object
      required: [id]
      properties:
        id:
          type: string
"##;
    let new_evidence = r##"{
  "format_version": "1.0",
  "elements": {
    "/paths/GET ~1users": {"evidence": "cited", "citation": {"file": "src/users.rs", "start_line": 10, "end_line": 10}},
    "/components/schemas/User": {"evidence": "static", "citation": {"file": "src/users.rs", "start_line": 4, "end_line": 4}},
    "/components/schemas/User/properties/id": {"evidence": "cited", "citation": {"file": "src/users.rs", "start_line": 5, "end_line": 5}}
  }
}
"##;
    fs::write(repo.join("openapi.yaml"), base_spec).expect("base spec");
    fs::write(repo.join("evidence.json"), base_evidence).expect("base evidence");
    git(&repo, &["add", "-A"]);
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(&repo)
        .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
        .args(["commit", "-q", "-m", "base"])
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("GIT_AUTHOR_DATE", "2020-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2020-01-01T00:00:00Z");
    hermetic_git(&mut command);
    assert!(command.status().expect("commit base").success());
    let from = git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();

    fs::write(repo.join("openapi.yaml"), new_spec).expect("new spec");
    fs::write(repo.join("evidence.json"), new_evidence).expect("new evidence");
    git(&repo, &["add", "-A"]);
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(&repo)
        .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
        .args(["commit", "-q", "-m", "port"])
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("GIT_AUTHOR_DATE", "2020-01-02T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2020-01-02T00:00:00Z");
    hermetic_git(&mut command);
    assert!(command.status().expect("commit port").success());
    let to = git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();

    let json_output = nasca(&[
        "changes",
        "--repo",
        repo_str(&repo),
        "--from",
        &from,
        "--to",
        &to,
        "--spec",
        "openapi.yaml",
        "--vimanam",
        NO_VIMANAM,
        "--json",
    ]);
    assert!(json_output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&json_output.stdout),
        include_str!("../../fixtures/changes/standard-report.json"),
        "standard JSON drifted from the base 779e0ab capture"
    );
    let human_output = nasca(&[
        "changes",
        "--repo",
        repo_str(&repo),
        "--from",
        &from,
        "--to",
        &to,
        "--spec",
        "openapi.yaml",
        "--vimanam",
        NO_VIMANAM,
    ]);
    assert!(human_output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&human_output.stdout),
        include_str!("../../fixtures/changes/standard-report.md"),
        "standard Markdown drifted from the base 779e0ab capture"
    );
}
