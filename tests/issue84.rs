//! End-to-end reproduction tests for issue #84: citation re-verification on
//! assemble, verification provenance, observed resets, and init drift.

use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");

const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.8"
serde = { version = "1", features = ["derive"] }
"#;

const AXUM_SOURCE: &str = r#"use axum::{Router, routing::get, Json};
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

fn git_ceiling() -> PathBuf {
    let temp = std::env::temp_dir();
    fs::canonicalize(&temp).unwrap_or(temp)
}

fn hermetic_git(command: &mut Command) {
    let home = std::env::temp_dir().join(format!(
        "nasca-issue84-git-home-{}-does-not-exist",
        std::process::id()
    ));
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
        .env("GIT_CEILING_DIRECTORIES", git_ceiling())
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"));
}

fn git_available() -> bool {
    let mut command = Command::new("git");
    command.arg("--version");
    hermetic_git(&mut command);
    command.output().is_ok_and(|out| out.status.success())
}

fn git(repo: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(repo)
        .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
        .args(args)
        .stdin(Stdio::null());
    hermetic_git(&mut command);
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

fn nasca(args: &[&str]) -> Output {
    let mut command = Command::new(BIN);
    command.args(args);
    command.env("GIT_CEILING_DIRECTORIES", git_ceiling());
    command.output().expect("spawn nasca")
}

fn nasca_json(args: &[&str]) -> Value {
    let output = nasca(args);
    assert!(
        output.status.success(),
        "nasca {args:?} failed: status {:?}, stdout: {}, stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "nasca {args:?} stdout is not JSON ({err}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn repo_str(repo: &Path) -> &str {
    repo.to_str().expect("utf8 repo path")
}

fn find_citation(source: &str, file: &str, needle: &str) -> Value {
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

fn schema_fragment(source: &str) -> Value {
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

fn submit_fragment(repo: &Path, claim_id: &str, fragment: &Value) -> Value {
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

fn seed_observed(repo: &Path, pointers: &[&str]) {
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

fn init_source_repo(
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

fn seed_schema_row(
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
fn mark_seeded_row_gate_verified(repo: &Path) {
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

#[test]
fn issue84_stale_citation_reverify_assemble_strict_and_observed_reset() {
    if !git_available() {
        eprintln!("skipping issue84 test: git is not available");
        return;
    }
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    fs::write(repo.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::create_dir_all(repo.join("src")).expect("mkdir src");
    fs::write(repo.join("src/server.rs"), AXUM_SOURCE).expect("write source");
    git(repo, &["init", "-q"]);
    let old_sha = commit(repo, "initial");

    let init = nasca_json(&["init", repo_str(repo), "--json"]);
    assert_eq!(init["git_commit"], old_sha);
    assert_eq!(init["drifted"], false);
    assert!(init["previous_commit"].is_null());
    assert_eq!(init["current_commit"], old_sha);

    let discover = nasca_json(&["discover", "--repo", repo_str(repo), "--json"]);
    assert_eq!(discover["schemas_enqueued"], 1);
    let batch = nasca_json(&[
        "next",
        "--repo",
        repo_str(repo),
        "--kind",
        "schema",
        "--json",
    ]);
    let claim_id = batch["claim_id"].as_str().expect("claim id");
    let submitted = submit_fragment(repo, claim_id, &schema_fragment(AXUM_SOURCE));
    assert_eq!(submitted["kept"], 3);
    assert_eq!(submitted["dropped"], 0);
    assert_eq!(submitted["task_status"], "done");

    let struct_pointer = "/components/schemas/RunSummary";
    let id_pointer = "/components/schemas/RunSummary/properties/id";
    let seed_pointer = "/components/schemas/RunSummary/properties/seed";
    seed_observed(repo, &[id_pointer, seed_pointer]);

    // Untouched files verify cleanly; the stored row carries verification
    // provenance from the initial commit.
    {
        use nasca::app::App;
        let app = App::open(repo).expect("open");
        let row = app
            .store()
            .expect("store")
            .get_verified_fragment("schema:RunSummary")
            .expect("get")
            .expect("row");
        assert_eq!(row.verified_commit, old_sha);
        assert_eq!(row.nasca_version, env!("CARGO_PKG_VERSION"));
        assert!(
            row.verified_at.ends_with('Z') && row.verified_at.len() == 20,
            "unexpected verified_at {:?}",
            row.verified_at
        );
    }
    let clean = nasca_json(&["verify", "--repo", repo_str(repo), "--json"]);
    assert_eq!(clean["stale"].as_array().expect("stale").len(), 0);
    assert_eq!(
        clean["observed_resets"].as_array().expect("resets").len(),
        0
    );
    assert_eq!(clean["checked_elements"], 3);
    assert_eq!(clean["valid_elements"], 3);

    // Shift lines by two and change the seed type, then commit.
    let changed = format!(
        "// preamble line 1\n// preamble line 2\n{}",
        AXUM_SOURCE.replace("pub seed: u64,", "pub seed: String,")
    );
    fs::write(repo.join("src/server.rs"), &changed).expect("write changed source");
    let new_sha = commit(repo, "change seed type");

    // `verify` reports stale + reset plan without writing.
    let verified = nasca_json(&["verify", "--repo", repo_str(repo), "--json"]);
    assert_eq!(verified["checked_elements"], 3);
    assert_eq!(verified["valid_elements"], 2);
    let stale = verified["stale"].as_array().expect("stale array");
    assert_eq!(stale.len(), 1);
    assert_eq!(stale[0]["task_id"], "schema:RunSummary");
    assert_eq!(stale[0]["pointer"], seed_pointer);
    assert_eq!(stale[0]["element_kind"], "requestField");
    assert_eq!(stale[0]["drop_reason"], "snippetMismatch");
    assert!(
        stale[0]["old_snippet"]
            .as_str()
            .expect("old snippet")
            .contains("pub seed: u64"),
        "{stale:?}"
    );
    assert!(
        stale[0]["new_snippet"]
            .as_str()
            .expect("new snippet")
            .contains("pub struct RunSummary {"),
        "{stale:?}"
    );
    let resets = verified["observed_resets"]
        .as_array()
        .expect("resets array");
    assert_eq!(resets.len(), 1);
    assert_eq!(resets[0]["task_id"], "schema:RunSummary");
    assert_eq!(resets[0]["pointer"], id_pointer);
    assert_eq!(resets[0]["previous_evidence"], "observed:2");
    assert_eq!(resets[0]["new_evidence"], "cited");
    assert_eq!(resets[0]["new_citation"]["start_line"], 8);
    assert_eq!(
        verified["requeued_tasks"],
        json!(["schema:RunSummary"]),
        "{verified}"
    );
    assert_eq!(
        verified["requeue_task_ids"],
        json!(["requeue:RunSummary"]),
        "{verified}"
    );
    // verify did not write anything.
    {
        use nasca::app::App;
        let app = App::open(repo).expect("open");
        let row = app
            .store()
            .expect("store")
            .get_verified_fragment("schema:RunSummary")
            .expect("get")
            .expect("row");
        let evidence: Value = serde_json::from_str(&row.evidence_json).expect("evidence");
        assert_eq!(evidence["kept"].as_array().expect("kept").len(), 3);
        assert!(
            evidence["kept"]
                .as_array()
                .expect("kept")
                .iter()
                .any(|record| record["pointer"] == seed_pointer
                    && record["evidence"] == "observed:2")
        );
        assert!(
            app.store()
                .expect("store")
                .get_task("requeue:RunSummary")
                .expect("get")
                .is_none()
        );
    }

    // Strict assemble fails without writing outputs or mutating the store.
    let strict = nasca(&["assemble", "--strict", "--repo", repo_str(repo), "--json"]);
    assert_eq!(strict.status.code(), Some(1));
    assert!(strict.stdout.is_empty(), "strict stdout must be empty");
    let strict_error: Value = serde_json::from_slice(&strict.stderr).expect("strict stderr json");
    assert_eq!(strict_error["error"]["code"], "stale_citations");
    assert!(!repo.join("openapi.yaml").exists());
    assert!(!repo.join("evidence.json").exists());
    {
        use nasca::app::App;
        let app = App::open(repo).expect("open");
        assert!(
            app.store()
                .expect("store")
                .get_task("requeue:RunSummary")
                .expect("get")
                .is_none()
        );
    }

    // Default assemble warns, drops the stale element, requeues the canonical
    // task, resets the relocated observed element, and emits provenance.
    let assembled = nasca_json(&["assemble", "--repo", repo_str(repo), "--json"]);
    assert_eq!(assembled["schemas"], 1);
    assert_eq!(assembled["stale"].as_array().expect("stale").len(), 1);
    assert_eq!(
        assembled["observed_resets"]
            .as_array()
            .expect("resets")
            .len(),
        1
    );
    assert_eq!(assembled["requeued_tasks"], json!(["schema:RunSummary"]));
    assert_eq!(assembled["requeue_task_ids"], json!(["requeue:RunSummary"]));
    let yaml = fs::read_to_string(repo.join("openapi.yaml")).expect("read yaml");
    assert!(yaml.contains("RunSummary"), "{yaml}");
    assert!(
        !yaml.contains("seed"),
        "stale seed leaked into YAML: {yaml}"
    );
    let evidence_text = fs::read_to_string(repo.join("evidence.json")).expect("read sidecar");
    let sidecar: Value = serde_json::from_str(&evidence_text).expect("sidecar json");
    assert_eq!(sidecar["openapi"], "3.1.0");
    assert_eq!(sidecar["provenance"]["commit"], new_sha);
    assert_eq!(
        sidecar["provenance"]["nasca_version"],
        env!("CARGO_PKG_VERSION")
    );
    let generated_at = sidecar["provenance"]["generated_at"]
        .as_str()
        .expect("generated_at");
    assert!(
        generated_at.ends_with('Z') && generated_at.len() == 20,
        "unexpected generated_at {generated_at:?}"
    );
    let elements = sidecar["elements"].as_object().expect("elements");
    assert_eq!(elements[struct_pointer]["citation"]["start_line"], 7);
    assert_ne!(elements[id_pointer]["evidence"], "observed:2");
    assert_eq!(elements[id_pointer]["citation"]["start_line"], 8);
    assert!(
        !elements.contains_key(seed_pointer),
        "stale element leaked into sidecar: {evidence_text}"
    );
    assert!(
        !evidence_text.contains("observed:2"),
        "observed grade must reset on relocation: {evidence_text}"
    );
    assert!(
        !evidence_text.contains("pub seed") && !evidence_text.contains("seed"),
        "stale citation/snippet leaked into sidecar: {evidence_text}"
    );

    // The stale seed was logged in the append-only drops table exactly once.
    {
        use nasca::app::App;
        let app = App::open(repo).expect("open");
        let drops = app
            .store()
            .expect("store")
            .list_drops()
            .expect("list drops");
        assert_eq!(drops.len(), 1, "expected exactly one drop: {drops:?}");
        assert_eq!(drops[0].task_id, "schema:RunSummary");
        assert_eq!(drops[0].element_kind, "requestField");
        assert_eq!(drops[0].pointer, seed_pointer);
        assert_eq!(drops[0].drop_reason, "snippetMismatch");
        let citation: Value =
            serde_json::from_str(&drops[0].citation_json).expect("drop citation json");
        assert_eq!(citation["file"], "src/server.rs");
        assert_eq!(citation["start_line"], 7);
        assert_eq!(citation["end_line"], 7);
        assert!(
            citation["snippet"]
                .as_str()
                .is_some_and(|snippet| snippet.contains("pub seed: u64")),
            "{citation}"
        );
        assert!(drops[0].created_at.ends_with('Z'));
        assert_eq!(drops[0].created_at.len(), 20);
    }

    // Stored row keeps the original verify commit while evidence/citation and
    // task status are updated in place.
    {
        use nasca::app::{App, TaskPayload};
        use nasca::io::store::{TaskKind, TaskStatus};

        let mut app = App::open(repo).expect("open");
        let store = app.store_mut().expect("store");
        let row = store
            .get_verified_fragment("schema:RunSummary")
            .expect("get")
            .expect("row");
        assert_eq!(row.verified_commit, old_sha);
        assert_eq!(row.nasca_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(row.kept_element_count, 2);
        let evidence: Value = serde_json::from_str(&row.evidence_json).expect("evidence");
        let kept = evidence["kept"].as_array().expect("kept");
        assert_eq!(kept.len(), 2);
        assert!(kept.iter().all(|record| record["pointer"] != seed_pointer));
        let id_record = kept
            .iter()
            .find(|record| record["pointer"] == id_pointer)
            .expect("id record");
        assert_eq!(id_record["evidence"], "cited");
        assert_eq!(id_record["citation"]["start_line"], 8);

        let task = store
            .get_task("requeue:RunSummary")
            .expect("get requeue")
            .expect("requeue task");
        assert_eq!(task.kind, TaskKind::Requeue);
        assert_eq!(task.status, TaskStatus::Pending);
        let payload =
            match TaskPayload::from_json(task.payload_json.as_deref().expect("payload json"))
                .expect("parse payload")
            {
                TaskPayload::Requeue(payload) => payload,
                other => panic!("expected requeue payload, got {other:?}"),
            };
        assert_eq!(payload.reason, "snippetMismatch");
        assert_eq!(payload.pointer.as_deref(), Some(seed_pointer));
        assert_eq!(payload.element_kind.as_deref(), Some("requestField"));
        assert_eq!(
            payload.canonical_task_id.as_deref(),
            Some("schema:RunSummary")
        );
        assert_eq!(payload.canonical_kind.as_deref(), Some("schema"));
        assert!(
            payload
                .expected
                .as_deref()
                .is_some_and(|old| old.contains("pub seed: u64")),
            "{payload:?}"
        );
        assert!(
            payload
                .observed
                .as_deref()
                .is_some_and(|new| new.contains("pub struct RunSummary {")),
            "{payload:?}"
        );
        assert!(
            payload
                .source_spans
                .declaration_span
                .as_ref()
                .is_some_and(|span| span.file == "src/server.rs"),
            "{payload:?}"
        );
    }

    // A second assemble is clean (no duplicate drops/requeues).
    let second = nasca_json(&["assemble", "--repo", repo_str(repo), "--json"]);
    assert_eq!(second["stale"].as_array().map_or(0, Vec::len), 0);
    assert!(second.get("requeued_tasks").is_none());
    {
        use nasca::app::App;
        let app = App::open(repo).expect("open");
        assert_eq!(
            app.store()
                .expect("store")
                .count_drops()
                .expect("count drops"),
            1,
            "second assemble must not duplicate drops"
        );
    }
}

#[test]
fn issue84_touched_optimization_rename_and_delete_detect_stale() {
    if !git_available() {
        eprintln!("skipping issue84 touched rename/delete test: git is not available");
        return;
    }
    for mode in ["rename", "delete"] {
        let source = "pub struct RunSummary {\n    pub id: String,\n}\n";
        let (_dir, repo, old_sha) = init_source_repo(source, &[]);
        nasca_json(&["init", repo_str(&repo), "--json"]);
        let declaration = find_citation(source, "src/server.rs", "pub struct RunSummary {");
        seed_schema_row(&repo, &old_sha, declaration, &[]);
        let clean = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
        assert_eq!(
            clean["stale"].as_array().expect("stale").len(),
            0,
            "{mode}: {clean}"
        );

        if mode == "rename" {
            git(&repo, &["mv", "src/server.rs", "src/moved.rs"]);
            commit(&repo, "rename cited file");
        } else {
            git(&repo, &["rm", "-q", "src/server.rs"]);
            commit(&repo, "delete cited file");
        }
        let verified = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
        let stale = verified["stale"].as_array().expect("stale array");
        assert_eq!(stale.len(), 1, "{mode}: {verified}");
        assert_eq!(stale[0]["task_id"], "schema:RunSummary");
        assert_eq!(
            stale[0]["pointer"], "/components/schemas/RunSummary",
            "{mode}: {verified}"
        );
        assert_eq!(stale[0]["drop_reason"], "fileMissing", "{mode}: {verified}");
    }
}

#[test]
fn issue84_touched_optimization_skips_only_gate_verified_rows() {
    if !git_available() {
        eprintln!("skipping issue84 gate-verified skip test: git is not available");
        return;
    }
    let source = "pub struct RunSummary {\n    pub id: String,\n}\n";
    let (_dir, repo, old_sha) = init_source_repo(source, &[]);
    nasca_json(&["init", repo_str(&repo), "--json"]);
    // The stored citation does not match the (unchanged) file: only a
    // re-verification can notice.
    let bad_declaration = json!({
        "file": "src/server.rs",
        "start_line": 1,
        "end_line": 1,
        "snippet": "pub struct Missing {",
    });
    seed_schema_row(&repo, &old_sha, bad_declaration, &[]);

    // Control: a legacy record without `gate_verified` is re-verified in full
    // even though every cited file is tracked and unchanged.
    let legacy = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(
        legacy["stale"].as_array().expect("stale array").len(),
        1,
        "{legacy}"
    );

    // With recorded gate passage the unchanged-file shortcut applies: the row
    // is skipped, so the stale stored snippet is not reported.
    mark_seeded_row_gate_verified(&repo);
    let skipped = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(
        skipped["stale"].as_array().map_or(0, Vec::len),
        0,
        "{skipped}"
    );
    assert_eq!(skipped["checked_elements"], 1, "{skipped}");
    assert_eq!(skipped["valid_elements"], 1, "{skipped}");

    // Touching the cited file disables the shortcut and the stale citation is
    // reported again, proving the skip above came from the optimization.
    fs::write(
        repo.join("src/server.rs"),
        "pub struct RunSummary {\n    pub id: u64,\n}\n",
    )
    .expect("touch source");
    let touched = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
    let stale = touched["stale"].as_array().expect("stale array");
    assert_eq!(stale.len(), 1, "{touched}");
    assert_eq!(stale[0]["drop_reason"], "snippetMismatch", "{touched}");
}

#[test]
fn issue84_touched_optimization_untracked_create_and_delete_fail_closed() {
    if !git_available() {
        eprintln!("skipping issue84 touched untracked test: git is not available");
        return;
    }
    // Ignored untracked cited file: first created/valid, then mutated. The
    // file is absent from the base tree so the optimization must not trust
    // `git diff` / non-ignored untracked listings to skip it.
    {
        let source = "pub struct RunSummary {\n    pub id: String,\n}\n";
        let (_dir, repo, old_sha) =
            init_source_repo(source, &[(".gitignore", "src/generated.rs\n")]);
        nasca_json(&["init", repo_str(&repo), "--json"]);
        let untracked = "pub struct RunSummary {\n}\n";
        fs::write(repo.join("src/generated.rs"), untracked).expect("write untracked file");
        let declaration = find_citation(untracked, "src/generated.rs", "pub struct RunSummary {");
        seed_schema_row(&repo, &old_sha, declaration, &[]);
        let clean = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
        assert_eq!(
            clean["stale"].as_array().expect("stale").len(),
            0,
            "{clean}"
        );

        fs::write(repo.join("src/generated.rs"), "pub struct Changed {\n}\n")
            .expect("mutate untracked file");
        let verified = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
        let stale = verified["stale"].as_array().expect("stale array");
        assert_eq!(stale.len(), 1, "{verified}");
        assert_eq!(stale[0]["drop_reason"], "snippetMismatch", "{verified}");
    }

    // Untracked cited file deleted before any commit: must not be skipped.
    {
        let source = "pub struct RunSummary {\n    pub id: String,\n}\n";
        let (_dir, repo, old_sha) = init_source_repo(source, &[]);
        nasca_json(&["init", repo_str(&repo), "--json"]);
        let untracked = "pub struct RunSummary {\n}\n";
        fs::write(repo.join("src/generated.rs"), untracked).expect("write untracked file");
        let declaration = find_citation(untracked, "src/generated.rs", "pub struct RunSummary {");
        seed_schema_row(&repo, &old_sha, declaration, &[]);
        let clean = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
        assert_eq!(
            clean["stale"].as_array().expect("stale").len(),
            0,
            "{clean}"
        );

        fs::remove_file(repo.join("src/generated.rs")).expect("delete untracked file");
        let verified = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
        let stale = verified["stale"].as_array().expect("stale array");
        assert_eq!(stale.len(), 1, "{verified}");
        assert_eq!(stale[0]["drop_reason"], "fileMissing", "{verified}");
    }
}

#[test]
fn issue84_legacy_empty_verified_commit_verifies_in_full() {
    let source = "pub struct RunSummary {\n    pub id: String,\n}\n";
    let (_dir, repo, _old_sha) = if git_available() {
        init_source_repo(source, &[])
    } else {
        let dir = tempdir().expect("tempdir");
        let repo = dir.path().to_path_buf();
        fs::write(repo.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
        fs::create_dir_all(repo.join("src")).expect("mkdir src");
        fs::write(repo.join("src/server.rs"), source).expect("write source");
        (dir, repo, String::new())
    };
    let init = nasca_json(&["init", repo_str(&repo), "--json"]);
    if git_available() {
        assert_eq!(init["git_commit"], init["current_commit"]);
    }
    // Stored row has empty verified_commit (legacy/migrated) and a citation
    // that no longer matches the unchanged file. It must verify in full
    // rather than falling back to meta.git_commit and skipping the file.
    let bad_declaration = json!({
        "file": "src/server.rs",
        "start_line": 1,
        "end_line": 1,
        "snippet": "pub struct Missing {",
    });
    seed_schema_row(&repo, "", bad_declaration, &[]);
    let verified = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
    let stale = verified["stale"].as_array().expect("stale array");
    assert_eq!(stale.len(), 1, "{verified}");
    assert_eq!(
        stale[0]["pointer"], "/components/schemas/RunSummary",
        "{verified}"
    );
    assert_eq!(stale[0]["drop_reason"], "snippetMismatch", "{verified}");
}

#[test]
fn issue84_ambiguous_duplicate_snippet_relocation_fails_closed() {
    if !git_available() {
        eprintln!("skipping issue84 ambiguous relocation test: git is not available");
        return;
    }
    const V1: &str = "pub struct RunSummary {\n    pub id: String,\n    pub seed: u64,\n}\n// gap\npub struct Other {\n    pub id: String,\n}\n";
    const V2: &str = "// preamble\npub struct Other {\n    pub id: String,\n}\n// gap\npub struct RunSummary {\n    pub id: String,\n    pub seed: u64,\n}\n";
    let (_dir, repo, old_sha) = init_source_repo(V1, &[]);
    nasca_json(&["init", repo_str(&repo), "--json"]);
    let declaration = json!({
        "file": "src/server.rs",
        "start_line": 1,
        "end_line": 1,
        "snippet": "pub struct RunSummary {",
    });
    let id_pointer = "/components/schemas/RunSummary/properties/id";
    let decl_pointer = "/components/schemas/RunSummary";
    let id_citation = json!({
        "file": "src/server.rs",
        "start_line": 2,
        "end_line": 2,
        "snippet": "    pub id: String,",
    });
    seed_schema_row(
        &repo,
        &old_sha,
        declaration,
        &[("id", id_citation, "observed:2")],
    );
    fs::write(repo.join("src/server.rs"), V2).expect("rewrite source");
    commit(
        &repo,
        "reorder structs so duplicate id is nearer original line",
    );

    let verified = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
    let stale = verified["stale"].as_array().expect("stale array");
    assert_eq!(stale.len(), 1, "{verified}");
    assert_eq!(stale[0]["pointer"], id_pointer, "{verified}");
    assert_eq!(stale[0]["drop_reason"], "snippetMismatch", "{verified}");
    assert_eq!(
        verified["observed_resets"]
            .as_array()
            .expect("resets")
            .len(),
        0,
        "ambiguous duplicate must not relocate/reset: {verified}"
    );

    let assembled = nasca_json(&["assemble", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(assembled["stale"][0]["pointer"], id_pointer, "{assembled}");
    let sidecar: Value =
        serde_json::from_str(assembled["evidence_json"].as_str().expect("evidence json"))
            .expect("parse sidecar");
    let elements = sidecar["elements"].as_object().expect("elements");
    assert_eq!(elements[decl_pointer]["citation"]["start_line"], 6);
    assert!(
        !elements.contains_key(id_pointer),
        "ambiguous id must be dropped, not relocated: {sidecar}"
    );
    for entry in elements.values() {
        assert_ne!(
            entry["citation"]["start_line"], 3,
            "must never relocate to Other.id at line 3: {sidecar}"
        );
    }
    {
        use nasca::app::App;
        let app = App::open(&repo).expect("open");
        let store = app.store().expect("store");
        let row = store
            .get_verified_fragment("schema:RunSummary")
            .expect("get")
            .expect("row");
        let evidence: Value = serde_json::from_str(&row.evidence_json).expect("evidence");
        let kept = evidence["kept"].as_array().expect("kept");
        assert_eq!(kept.len(), 1, "{evidence}");
        assert_eq!(kept[0]["pointer"], decl_pointer);
        assert_eq!(kept[0]["citation"]["start_line"], 6);
        assert!(!row.evidence_json.contains("observed:2"));
        let drops = store.list_drops().expect("drops");
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].pointer, id_pointer);
    }
}

#[test]
fn issue84_concurrent_assemble_serializes_mutations() {
    use std::sync::{Arc, Barrier};

    if !git_available() {
        eprintln!("skipping issue84 concurrent assemble test: git is not available");
        return;
    }
    let (_dir, repo, old_sha) = init_source_repo(AXUM_SOURCE, &[]);
    let init = nasca_json(&["init", repo_str(&repo), "--json"]);
    assert_eq!(init["git_commit"], old_sha);
    let discover = nasca_json(&["discover", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(discover["schemas_enqueued"], 1);
    let batch = nasca_json(&[
        "next",
        "--repo",
        repo_str(&repo),
        "--kind",
        "schema",
        "--json",
    ]);
    let claim_id = batch["claim_id"].as_str().expect("claim id");
    let submitted = submit_fragment(&repo, claim_id, &schema_fragment(AXUM_SOURCE));
    assert_eq!(submitted["kept"], 3);

    let changed = format!(
        "// preamble line 1\n// preamble line 2\n{}",
        AXUM_SOURCE.replace("pub seed: u64,", "pub seed: String,")
    );
    fs::write(repo.join("src/server.rs"), changed).expect("write changed source");
    commit(&repo, "stale source for concurrent assemble");

    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for _ in 0..2 {
        let repo = repo.clone();
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            use nasca::app::App;
            barrier.wait();
            let app = App::open(&repo).expect("open workspace");
            app.assemble(false)
        }));
    }
    let results: Vec<_> = handles
        .into_iter()
        .map(|handle| {
            handle
                .join()
                .expect("join assemble thread")
                .expect("assemble")
        })
        .collect();
    assert_eq!(results.len(), 2);
    let stale_total: usize = results.iter().map(|result| result.stale.len()).sum();
    assert_eq!(stale_total, 1, "expected one serialized stale detection");
    for result in &results {
        assert!(
            !result.yaml.contains("seed"),
            "stale element leaked into assembled YAML: {}",
            result.yaml
        );
        assert!(
            result
                .stale
                .iter()
                .all(|stale| stale.pointer.ends_with("/properties/seed"))
        );
    }
    use nasca::app::App;
    let app = App::open(&repo).expect("open");
    let store = app.store().expect("store");
    let drops = store.list_drops().expect("list drops");
    assert_eq!(
        drops.len(),
        1,
        "concurrent assemble duplicated drops: {drops:?}"
    );
    assert!(
        drops[0].pointer.ends_with("/properties/seed"),
        "{:?}",
        drops[0]
    );
    let task = store
        .get_task("requeue:RunSummary")
        .expect("get requeue")
        .expect("requeue task");
    assert_eq!(task.kind, nasca::io::store::TaskKind::Requeue);
}

#[test]
fn issue84_assemble_output_failure_rolls_back_verification_mutations() {
    if !git_available() {
        eprintln!("skipping issue84 output rollback test: git is not available");
        return;
    }
    let (_dir, repo, old_sha) = init_source_repo(AXUM_SOURCE, &[]);
    let init = nasca_json(&["init", repo_str(&repo), "--json"]);
    assert_eq!(init["git_commit"], old_sha);
    let discover = nasca_json(&["discover", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(discover["schemas_enqueued"], 1);
    let batch = nasca_json(&[
        "next",
        "--repo",
        repo_str(&repo),
        "--kind",
        "schema",
        "--json",
    ]);
    let submitted = submit_fragment(
        &repo,
        batch["claim_id"].as_str().expect("claim id"),
        &schema_fragment(AXUM_SOURCE),
    );
    assert_eq!(submitted["kept"], 3);

    let initial = nasca_json(&["assemble", "--repo", repo_str(&repo), "--json"]);
    let old_openapi = initial["yaml"].as_str().expect("initial yaml").to_owned();
    assert_eq!(
        fs::read_to_string(repo.join("openapi.yaml")).expect("openapi file"),
        old_openapi
    );

    let changed = format!(
        "// preamble line 1\n// preamble line 2\n{}",
        AXUM_SOURCE.replace("pub seed: u64,", "pub seed: String,")
    );
    fs::write(repo.join("src/server.rs"), changed).expect("write stale source");
    commit(&repo, "stale source before failed assemble");

    let evidence_path = repo.join("evidence.json");
    fs::remove_file(&evidence_path).expect("remove old evidence");
    fs::create_dir(&evidence_path).expect("block evidence with directory");
    let failed = nasca(&["assemble", "--repo", repo_str(&repo), "--json"]);
    assert!(
        !failed.status.success(),
        "assembly must fail on blocked output"
    );
    let error: Value = serde_json::from_slice(&failed.stderr).expect("error json");
    assert_eq!(error["error"]["code"], "io_error", "{error}");
    assert_eq!(
        fs::read_to_string(repo.join("openapi.yaml")).expect("restored openapi"),
        old_openapi,
        "previous openapi.yaml must be restored on output failure"
    );

    // The stale verification mutation was rolled back with the transaction.
    {
        use nasca::app::App;
        let app = App::open(&repo).expect("open");
        let store = app.store().expect("store");
        let row = store
            .get_verified_fragment("schema:RunSummary")
            .expect("get")
            .expect("row");
        let evidence: Value = serde_json::from_str(&row.evidence_json).expect("evidence");
        let kept = evidence["kept"].as_array().expect("kept");
        assert_eq!(kept.len(), 3, "failed assemble must not mutate the row");
        assert!(
            kept.iter().any(|record| record["pointer"]
                .as_str()
                .is_some_and(|pointer| pointer.ends_with("/properties/seed"))),
            "{evidence}"
        );
        assert_eq!(store.count_drops().expect("drops"), 0);
        assert!(
            store
                .get_task("requeue:RunSummary")
                .expect("get requeue")
                .is_none()
        );
    }

    fs::remove_dir(&evidence_path).expect("remove blocker");
    let assembled = nasca_json(&["assemble", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(assembled["stale"].as_array().expect("stale").len(), 1);
    {
        use nasca::app::App;
        let app = App::open(&repo).expect("open");
        let store = app.store().expect("store");
        assert_eq!(store.count_drops().expect("drops"), 1);
        let row = store
            .get_verified_fragment("schema:RunSummary")
            .expect("get")
            .expect("row");
        assert_eq!(row.kept_element_count, 2);
    }
}

#[test]
fn issue84_init_reports_drift_and_requires_repin() {
    if !git_available() {
        eprintln!("skipping issue84 init drift test: git is not available");
        return;
    }
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    fs::write(repo.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::create_dir_all(repo.join("src")).expect("mkdir src");
    fs::write(repo.join("src/server.rs"), AXUM_SOURCE).expect("write source");
    git(repo, &["init", "-q"]);
    let old_sha = commit(repo, "initial");

    let first = nasca_json(&["init", repo_str(repo), "--json"]);
    assert_eq!(first["git_commit"], old_sha);
    assert_eq!(first["drifted"], false);

    fs::write(repo.join("src/server.rs"), "pub fn build() {}\n").expect("write change");
    let new_sha = commit(repo, "second");

    // Second init reports drift and keeps the old pin.
    let drifted = nasca_json(&["init", repo_str(repo), "--json"]);
    assert_eq!(drifted["git_commit"], old_sha);
    assert_eq!(drifted["previous_commit"], old_sha);
    assert_eq!(drifted["current_commit"], new_sha);
    assert_eq!(drifted["drifted"], true);
    assert_eq!(drifted["repinned"], false);
    {
        use nasca::app::App;
        let app = App::open(repo).expect("open");
        let meta = app
            .store()
            .expect("store")
            .get_meta()
            .expect("meta")
            .expect("row");
        assert_eq!(meta.git_commit, old_sha);
    }

    // Human init warns and keeps the old pin.
    let human = nasca(&["init", "--repo", repo_str(repo)]);
    assert!(human.status.success());
    let stdout = String::from_utf8_lossy(&human.stdout);
    let stderr = String::from_utf8_lossy(&human.stderr);
    assert!(stdout.contains("drift:"), "{stdout}");
    assert!(stderr.contains("--repin"), "{stderr}");

    // Explicit --repin accepts the new SHA.
    let repinned = nasca_json(&["init", "--repin", repo_str(repo), "--json"]);
    assert_eq!(repinned["git_commit"], new_sha);
    assert_eq!(repinned["previous_commit"], old_sha);
    assert_eq!(repinned["current_commit"], new_sha);
    assert_eq!(repinned["drifted"], true);
    assert_eq!(repinned["repinned"], true);
    {
        use nasca::app::App;
        let app = App::open(repo).expect("open");
        let meta = app
            .store()
            .expect("store")
            .get_meta()
            .expect("meta")
            .expect("row");
        assert_eq!(meta.git_commit, new_sha);
    }
    let stable = nasca_json(&["init", repo_str(repo), "--json"]);
    assert_eq!(stable["git_commit"], new_sha);
    assert_eq!(stable["drifted"], false);
}

#[test]
fn issue84_touched_optimization_falls_back_for_nested_repo_root() {
    if !git_available() {
        eprintln!("skipping issue84 nested-root test: git is not available");
        return;
    }
    let source = "pub struct RunSummary {\n    pub id: String,\n}\n";
    let dir = tempdir().expect("tempdir");
    let top = dir.path();
    let service = top.join("service");
    fs::create_dir_all(service.join("src")).expect("mkdir service src");
    fs::write(service.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::write(service.join("src/server.rs"), source).expect("write source");
    git(top, &["init", "-q"]);
    let old_sha = commit(top, "initial nested fixture");
    nasca_json(&["init", repo_str(&service), "--json"]);

    let bad_declaration = json!({
        "file": "src/server.rs",
        "start_line": 1,
        "end_line": 1,
        "snippet": "pub struct Missing {",
    });
    seed_schema_row(&service, &old_sha, bad_declaration, &[]);

    // The service root is not the git work-tree top level, so the touched-file
    // optimization must decline to skip and full re-verification must detect
    // the stale citation in the unchanged nested file.
    let verified = nasca_json(&["verify", "--repo", repo_str(&service), "--json"]);
    let stale = verified["stale"].as_array().expect("stale array");
    assert_eq!(stale.len(), 1, "{verified}");
    assert_eq!(stale[0]["task_id"], "schema:RunSummary", "{verified}");
    assert_eq!(stale[0]["drop_reason"], "snippetMismatch", "{verified}");
}

#[test]
fn issue84_touched_optimization_falls_back_for_non_ancestor_verified_commit() {
    if !git_available() {
        eprintln!("skipping issue84 non-ancestor test: git is not available");
        return;
    }
    let source = "pub struct RunSummary {\n    pub id: String,\n}\n";
    let (_dir, repo, old_sha) = init_source_repo(source, &[]);
    nasca_json(&["init", repo_str(&repo), "--json"]);

    // Create a side branch commit whose tree still contains the cited file
    // unchanged, then move HEAD back to the original commit. The side commit
    // exists and tracks the file but is not an ancestor of HEAD.
    git(&repo, &["checkout", "-q", "-b", "side"]);
    fs::write(repo.join("extra.txt"), "side branch\n").expect("write extra");
    let side_sha = commit(&repo, "side branch commit");
    git(&repo, &["checkout", "-q", "--detach", &old_sha]);
    assert_ne!(side_sha, old_sha);

    let bad_declaration = json!({
        "file": "src/server.rs",
        "start_line": 1,
        "end_line": 1,
        "snippet": "pub struct Missing {",
    });
    seed_schema_row(&repo, &side_sha, bad_declaration, &[]);

    let verified = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
    let stale = verified["stale"].as_array().expect("stale array");
    assert_eq!(stale.len(), 1, "{verified}");
    assert_eq!(stale[0]["task_id"], "schema:RunSummary", "{verified}");
    assert_eq!(stale[0]["drop_reason"], "snippetMismatch", "{verified}");
}

#[test]
fn parser_accepts_verify_strict_and_repin_flags() {
    use clap::Parser;
    use nasca::cli::{Cli, Command as CliCommand};

    let verify = Cli::try_parse_from(["nasca", "verify", "--json"]).expect("parse verify");
    assert!(verify.json);
    assert!(matches!(verify.command, CliCommand::Verify(_)));

    let assemble =
        Cli::try_parse_from(["nasca", "assemble", "--strict"]).expect("parse strict assemble");
    match assemble.command {
        CliCommand::Assemble(args) => {
            assert!(args.strict);
            assert!(!args.inline_evidence);
        }
        other => panic!("expected assemble, got {other:?}"),
    }
    let init = Cli::try_parse_from(["nasca", "init", "--repin"]).expect("parse repin init");
    match init.command {
        CliCommand::Init(args) => assert!(args.repin),
        other => panic!("expected init, got {other:?}"),
    }
}

// Keep OsStr import used on all platforms (helper signature compatibility).
#[allow(dead_code)]
fn _assert_os_str(_: &OsStr) {}
