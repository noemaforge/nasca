//! End-to-end reproduction tests for issue #84: citation re-verification on
//! assemble, verification provenance, observed resets, and init drift.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use tempfile::tempdir;

pub(super) use crate::harness::{BIN, git, git_available, nasca, nasca_json, repo_str};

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

pub(super) async fn get_runs() -> Json<RunSummary> {
    let summary = RunSummary { id: "run".to_owned(), seed: 7 };
    Json(summary)
}
"#;

pub(super) fn commit(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

pub(super) fn find_citation(source: &str, file: &str, needle: &str) -> Value {
    let matches: Vec<(u32, &str)> = source
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(needle))
        .map(|(index, line)| (index as u32 + 1, line))
        .collect();
    assert_eq!(matches.len(), 1, "expected one line for {needle:?}");
    let (line, snippet) = matches[0];
    json!({
        "file": file,
        "start_line": line,
        "end_line": line,
        "snippet": snippet,
    })
}

pub(super) fn schema_fragment(source: &str) -> Value {
    json!({
        "kind": "schema",
        "task_id": "schema:RunSummary",
        "name": "RunSummary",
        "source_kind": "deterministic_static",
        "citation": find_citation(source, "src/server.rs", "pub struct RunSummary {"),
        "properties": {
            "id": {
                "schema_type": "string",
                "required": true,
                "citation": find_citation(source, "src/server.rs", "pub id: String,"),
            },
            "seed": {
                "schema_type": "integer",
                "required": true,
                "citation": find_citation(source, "src/server.rs", "pub seed: u64,"),
            }
        }
    })
}

pub(super) fn submit_fragment(repo: &Path, claim_id: &str, fragment: &Value) -> Value {
    let text = serde_json::to_string(fragment).expect("serialize fragment");
    let mut child = Command::new(BIN)
        .args([
            "submit",
            "-",
            "--repo",
            repo_str(repo),
            "--claim-id",
            claim_id,
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn submit");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(text.as_bytes())
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait submit");
    assert!(
        output.status.success(),
        "submit failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("submit json")
}

pub(super) fn seed_observed(repo: &Path, pointers: &[&str]) {
    use nasca::app::{App, FragmentEvidence};

    let mut app = App::open(repo).expect("open workspace");
    let store = app.store_mut().expect("store");
    let mut row = store
        .get_verified_fragment("schema:RunSummary")
        .expect("get fragment")
        .expect("fragment row");
    let mut evidence: FragmentEvidence =
        serde_json::from_str(&row.evidence_json).expect("parse evidence");
    for pointer in pointers {
        let record = evidence
            .kept
            .iter_mut()
            .find(|record| record.pointer == *pointer)
            .unwrap_or_else(|| panic!("missing kept element {pointer}"));
        record.evidence = "observed:2".to_owned();
    }
    row.evidence_json = serde_json::to_string(&evidence).expect("serialize evidence");
    store
        .upsert_verified_fragment(&row)
        .expect("upsert observed evidence");
}

pub(super) fn init_source_repo(
    source: &str,
    extra_files: &[(&str, &str)],
) -> (tempfile::TempDir, PathBuf, String) {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().to_path_buf();
    fs::write(repo.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::create_dir_all(repo.join("src")).expect("mkdir src");
    fs::write(repo.join("src/server.rs"), source).expect("write source");
    for (path, content) in extra_files {
        let full = repo.join(path);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("mkdir parent");
        }
        fs::write(full, content).expect("write extra file");
    }
    git(&repo, &["init", "-q"]);
    let sha = commit(&repo, "initial");
    (dir, repo, sha)
}

pub(super) fn seed_schema_row(
    repo: &Path,
    verified_commit: &str,
    declaration: Value,
    properties: &[(&str, Value, &str)],
) {
    use std::collections::BTreeMap;

    use nasca::app::{App, FragmentEvidence, KeptElementRecord};
    use nasca::core::citation::SourceKind;
    use nasca::core::fragment::{
        Citation, DraftFragment, PropertyDraft, SchemaFragment, SchemaType,
    };
    use nasca::io::store::VerifiedFragment;

    let declaration: Citation = serde_json::from_value(declaration).expect("declaration citation");
    let mut property_drafts = BTreeMap::new();
    let mut kept = vec![KeptElementRecord {
        pointer: "/components/schemas/RunSummary".to_owned(),
        element_kind: "requestField".to_owned(),
        evidence: "cited".to_owned(),
        citation: Some(declaration.clone()),
        depends_on: Vec::new(),
        gate_verified: false,
        dependency_status: None,
    }];
    for (name, citation, evidence) in properties {
        let citation: Citation =
            serde_json::from_value(citation.clone()).expect("property citation");
        property_drafts.insert(
            (*name).to_owned(),
            PropertyDraft {
                constraints: nasca::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: true,
                citation: citation.clone(),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
        kept.push(KeptElementRecord {
            pointer: format!("/components/schemas/RunSummary/properties/{name}"),
            element_kind: "requestField".to_owned(),
            evidence: (*evidence).to_owned(),
            citation: Some(citation),
            depends_on: Vec::new(),
            gate_verified: false,
            dependency_status: None,
        });
    }
    let fragment = DraftFragment::Schema(SchemaFragment {
        constraints: nasca::core::fragment::Constraints::default(),
        schema_type: nasca::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: SourceKind::LlmDraft,
        citation: declaration,
        description: None,
        properties: property_drafts,
    });
    let kept_element_count = kept.len();
    let evidence = FragmentEvidence {
        task_id: "schema:RunSummary".to_owned(),
        kind: "schema".to_owned(),
        target_key: "RunSummary".to_owned(),
        kept,
    };
    let row = VerifiedFragment {
        task_id: "schema:RunSummary".to_owned(),
        kind: "schema".to_owned(),
        target_key: "RunSummary".to_owned(),
        fragment_json: serde_json::to_string(&fragment).expect("serialize fragment"),
        evidence_json: serde_json::to_string(&evidence).expect("serialize evidence"),
        kept_element_count,
        updated_at: "2026-01-01T00:00:00Z".to_owned(),
        verified_commit: verified_commit.to_owned(),
        nasca_version: env!("CARGO_PKG_VERSION").to_owned(),
        verified_at: "2026-01-01T00:00:00Z".to_owned(),
    };
    let mut app = App::open(repo).expect("open workspace");
    app.store_mut()
        .expect("store")
        .upsert_verified_fragment(&row)
        .expect("upsert seeded row");
}

/// Mark a seeded row as written by the current gate: every kept element
/// recorded gate passage and a complete dependency derivation, so the
/// touched-file optimization may skip it (#131).
pub(super) fn mark_seeded_row_gate_verified(repo: &Path) {
    use nasca::app::{App, FragmentEvidence};
    use nasca::core::dependency::DependencyStatus;

    let mut app = App::open(repo).expect("open workspace");
    let store = app.store_mut().expect("store");
    let mut row = store
        .get_verified_fragment("schema:RunSummary")
        .expect("get fragment")
        .expect("fragment row");
    let mut evidence: FragmentEvidence =
        serde_json::from_str(&row.evidence_json).expect("parse evidence");
    for record in &mut evidence.kept {
        record.gate_verified = true;
        record.dependency_status = Some(DependencyStatus::Known);
    }
    row.evidence_json = serde_json::to_string(&evidence).expect("serialize evidence");
    store
        .upsert_verified_fragment(&row)
        .expect("upsert gate-verified row");
}
