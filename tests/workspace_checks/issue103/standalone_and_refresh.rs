//! End-to-end tests for issue #103: evidence dependencies beyond the directly
//! cited span.
//!
//! A citation proves a snippet at `file:line`, but a claim can also rest on
//! source outside that span (a referenced type definition, a handler helper, a
//! shared DTO, a `$ref` target). These tests submit fragments whose task
//! payload metadata names such dependencies, then change, move, or keep the
//! dependency source and check that re-verification/assembly requeues exactly
//! when the dependency no longer verifies.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use nasca::app::{
    App, DependencyStats, FragmentEvidence, KeptElementRecord, RefreshOptions, TaskPayload,
};
use nasca::core::dependency::{DependencyKind, DependencyStatus};
use nasca::core::fragment::{DraftFragment, PropertyDraft, SchemaFragment, SchemaType};
use tempfile::tempdir;

use super::helpers::*;

/// Write a minimal assembled pair (one schema element) whose evidence entry
/// carries `depends_on`, then run portable verification against `repo`.
fn standalone_report(
    repo: &Path,
    depends_on: serde_json::Value,
    strict: bool,
) -> nasca::standalone::StandaloneReport {
    write_file(
        repo,
        "src/ids.rs",
        "pub struct User {\n    pub id: RunId,\n}\n",
    );
    let spec = repo.join("openapi.yaml");
    fs::write(
        &spec,
        "openapi: \"3.1.0\"\ninfo:\n  title: \"Fixture\"\n  version: \"0.1.0\"\npaths: {}\ncomponents:\n  schemas:\n    User:\n      type: \"object\"\n",
    )
    .expect("write spec");
    let evidence = serde_json::json!({
        "openapi": "3.1.0",
        "format_version": "1.1",
        "$schema": "https://vimanam.dev/nasca/schemas/evidence-v1.schema.json",
        "elements": {
            "/components/schemas/User": {
                "evidence": "cited",
                "citation": {
                    "file": "src/ids.rs",
                    "start_line": 1,
                    "end_line": 1
                },
                "depends_on": depends_on
            }
        }
    });
    let evidence_path = repo.join("evidence.json");
    fs::write(
        &evidence_path,
        serde_json::to_string_pretty(&evidence).expect("evidence json"),
    )
    .expect("write evidence");
    nasca::standalone::run(&nasca::standalone::StandaloneOptions {
        spec,
        evidence: evidence_path,
        repo: repo.to_path_buf(),
        strict,
    })
    .expect("standalone run")
}

#[test]
fn standalone_checks_dependency_spans_and_strictness() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();

    // A dependency span inside the checkout verifies.
    let report = standalone_report(
        repo,
        serde_json::json!([{
            "file": "src/ids.rs", "start_line": 1, "end_line": 3,
            "kind": "type_definition", "name": "User"
        }]),
        false,
    );
    assert!(report.evidence_errors.is_empty(), "{report:?}");
    assert!(report.stale.is_empty(), "{report:?}");
    assert_eq!(report.exit_code, 0);

    // A missing dependency file is reported as dependencyStale; non-strict
    // runs still exit 0.
    let report = standalone_report(
        repo,
        serde_json::json!([{ "file": "src/missing.rs", "kind": "module" }]),
        false,
    );
    assert_eq!(report.exit_code, 0);
    assert!(
        report
            .stale
            .iter()
            .any(|stale| stale.reason == "dependencyStale"),
        "{report:?}"
    );

    // An out-of-range dependency is stale, and --strict exits 1.
    let report = standalone_report(
        repo,
        serde_json::json!([{
            "file": "src/ids.rs", "start_line": 1, "end_line": 99,
            "kind": "helper"
        }]),
        true,
    );
    assert_eq!(report.exit_code, 1);
    assert!(
        report
            .stale
            .iter()
            .any(|stale| stale.reason == "dependencyStale"),
        "{report:?}"
    );

    // Absolute and parent-traversing paths are rejected at parse time.
    for file in ["../secret.rs", "/etc/passwd"] {
        let report = standalone_report(
            repo,
            serde_json::json!([{ "file": file, "kind": "module" }]),
            false,
        );
        assert!(!report.evidence_errors.is_empty(), "{file}: {report:?}");
    }
}

#[test]
#[cfg(unix)]
fn standalone_dependency_symlink_escape_is_stale() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join("src")).expect("repo dirs");
    fs::write(dir.path().join("secret.rs"), "secret\n").expect("write outside file");
    std::os::unix::fs::symlink("../../secret.rs", repo.join("src/link.rs"))
        .expect("symlink escape");

    let report = standalone_report(
        &repo,
        serde_json::json!([{ "file": "src/link.rs", "kind": "module" }]),
        true,
    );
    assert_eq!(report.exit_code, 1);
    let stale = report
        .stale
        .iter()
        .find(|stale| stale.reason == "dependencyStale")
        .unwrap_or_else(|| panic!("expected dependencyStale: {report:?}"));
    assert!(
        stale
            .detail
            .as_deref()
            .is_some_and(|detail| detail.contains("escapes the repository")),
        "{stale:?}"
    );
}

const REFRESH_SERVER_SOURCE: &str = "use axum::{Router, routing::get, Json};\nuse serde::Serialize;\n\n#[derive(Debug, Serialize)]\npub struct RunSummary {\n    pub id: RunId,\n}\n\npub fn build() -> Router {\n    Router::new().route(\"/api/runs\", get(get_runs))\n}\n\nasync fn get_runs() -> Json<RunSummary> {\n    Json(RunSummary { id: RunId { value: \"x\".to_owned() } })\n}\n";

fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

fn git(repo: &Path, args: &[&str]) -> String {
    let home = std::env::temp_dir().join(format!(
        "nasca-issue103-git-home-{}-does-not-exist",
        std::process::id()
    ));
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(repo)
        .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
        .args(args)
        .stdin(std::process::Stdio::null());
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
        .env("GIT_CEILING_DIRECTORIES", std::env::temp_dir())
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"));
    let output = command.output().expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn commit(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

#[test]
fn refresh_reverifies_when_only_a_dependency_file_changed() {
    if !git_available() {
        eprintln!("skipping issue103 refresh test: git is not available");
        return;
    }
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    write_file(
        repo,
        "Cargo.toml",
        "[package]\nname = \"fixture\"\n\n[dependencies]\naxum = \"0.8\"\nserde = { version = \"1\", features = [\"derive\"] }\n",
    );
    write_file(repo, "src/ids.rs", IDS_SOURCE);
    write_file(repo, "src/server.rs", REFRESH_SERVER_SOURCE);
    git(repo, &["init", "-q"]);
    let _initial = commit(repo, "initial");
    let mut app = App::init(repo).expect("init workspace");
    app.discover(&[]).expect("discover");

    let declaration = citation("src/server.rs", 5, 5, "pub struct RunSummary {");
    let id_citation = citation("src/server.rs", 6, 6, "    pub id: RunId,");
    let id_pointer = "/components/schemas/RunSummary/properties/id".to_owned();
    let fragment = SchemaFragment {
        constraints: nasca::core::fragment::Constraints::default(),
        schema_type: nasca::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: nasca::core::fragment::SourceKind::DeterministicStatic,
        citation: declaration.clone(),
        description: None,
        properties: BTreeMap::from([(
            "id".to_owned(),
            PropertyDraft {
                constraints: nasca::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::Object,
                format: None,
                schema_ref: None,
                required: true,
                citation: id_citation.clone(),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        )]),
    };
    let records = vec![
        KeptElementRecord {
            pointer: "/components/schemas/RunSummary".to_owned(),
            element_kind: "requestField".to_owned(),
            evidence: "static".to_owned(),
            citation: Some(declaration),
            depends_on: Vec::new(),
            gate_verified: false,
            dependency_status: Some(DependencyStatus::Known),
        },
        KeptElementRecord {
            pointer: id_pointer.clone(),
            element_kind: "requestField".to_owned(),
            evidence: "cited".to_owned(),
            citation: Some(id_citation),
            depends_on: vec![
                nasca::core::dependency::Dependency::from_citation(
                    DependencyKind::TypeDefinition,
                    Some("RunId".to_owned()),
                    &run_id_citation(),
                ),
                nasca::core::dependency::Dependency::from_citation(
                    DependencyKind::TypeDefinition,
                    Some("RunId.value".to_owned()),
                    &run_id_value_citation(),
                ),
            ],
            gate_verified: false,
            dependency_status: Some(DependencyStatus::Known),
        },
    ];
    let evidence = FragmentEvidence {
        task_id: "schema:RunSummary".to_owned(),
        kind: "schema".to_owned(),
        target_key: "RunSummary".to_owned(),
        kept: records,
    };
    let row = nasca::app::verified_fragment_from_draft(
        &DraftFragment::Schema(fragment),
        serde_json::to_string(&evidence).expect("evidence json"),
        2,
        "2026-01-01T00:00:00Z",
    )
    .expect("verified fragment");
    app.store_mut()
        .expect("store")
        .upsert_verified_fragment(&row)
        .expect("seed verified row");

    // Only the dependency file changes: the row's own citation is untouched,
    // so refresh can only re-verify it through its dependency set.
    write_file(
        repo,
        "src/ids.rs",
        "pub struct RunId {\n    pub value: u64,\n}\n",
    );
    let summary = app.refresh(&RefreshOptions::new()).expect("refresh");
    assert!(
        summary.changed_schemas.contains(&"RunSummary".to_owned()),
        "dependency file change must mark RunSummary changed: {summary:?}"
    );
    assert!(
        summary
            .stale_elements
            .iter()
            .any(|stale| stale.pointer == id_pointer && stale.drop_reason == "dependencyStale"),
        "expected a dependencyStale element: {summary:?}"
    );
    assert!(
        summary
            .tasks_requeued
            .contains(&"requeue:RunSummary".to_owned()),
        "expected requeue:RunSummary: {summary:?}"
    );
    let requeue = app
        .store()
        .expect("store")
        .get_task("requeue:RunSummary")
        .expect("get requeue")
        .expect("requeue task");
    match TaskPayload::from_json(requeue.payload_json.as_deref().expect("payload"))
        .expect("parse requeue")
    {
        TaskPayload::Requeue(payload) => assert_eq!(payload.reason, "dependencyStale"),
        other => panic!("expected requeue payload, got {other:?}"),
    }
}

#[test]
fn report_counts_dependencies_by_kind_and_unknown() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    write_file(repo, "src/ids.rs", IDS_SOURCE);
    write_file(repo, "src/domain.rs", DOMAIN_SOURCE);
    let mut app = App::init(repo).expect("init workspace");
    submit_summary_with_type_dependency(&mut app);

    let report = app.report().expect("report");
    let dependencies: &DependencyStats = &report.dependencies;
    assert_eq!(dependencies.elements, 3, "{dependencies:?}");
    assert_eq!(dependencies.with_dependencies, 1, "{dependencies:?}");
    // The referenced type contributes its declaration and its member span.
    assert_eq!(dependencies.total, 2, "{dependencies:?}");
    assert_eq!(dependencies.by_kind.get("type_definition"), Some(&2));
    // The declaration and the untyped seed property are known-none.
    assert_eq!(dependencies.without_dependencies, 2, "{dependencies:?}");
    assert_eq!(dependencies.unknown, 0, "{dependencies:?}");
    assert_eq!(dependencies.partial, 0, "{dependencies:?}");
}
