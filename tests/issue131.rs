//! Regression tests for issue #131: an undeclared schema property must not ride
//! the deterministic-static structural exemption, and the unchanged-file
//! shortcut must only trust elements whose gate passage was recorded.
//!
//! The end-to-end cases run the real `nasca` binary in a committed repository
//! (the shortcut's normal case) and in the same tree without commits, and
//! assert the same outcome in both: the invented `owner` field is dropped at
//! submit, `verify` agrees, and `assemble --strict` neither fails nor emits it.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use nasca::app::{App, DiscoverOptions, FragmentEvidence, SchemaSelection};
use nasca::core::citation::SourceKind;
use nasca::core::fragment::{Citation, DraftFragment, PropertyDraft, SchemaFragment, SchemaType};
use nasca::io::store::TaskKind;
use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");

const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.8"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
"#;

/// The source from issue #131, verbatim.
const AXUM_SOURCE: &str = r#"use axum::{Router, routing::get, Json};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
}

pub fn build() -> Router {
    Router::new().route("/api/runs", get(get_runs))
}

async fn get_runs() -> Json<RunSummary> {
    Json(RunSummary { id: "run".to_owned() })
}
"#;

// ---------------------------------------------------------------------------
// Process helpers
// ---------------------------------------------------------------------------

fn git_ceiling() -> PathBuf {
    let temp = std::env::temp_dir();
    fs::canonicalize(&temp).unwrap_or(temp)
}

fn hermetic_git(command: &mut Command) {
    let home = std::env::temp_dir().join(format!(
        "nasca-issue131-git-home-{}-does-not-exist",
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

fn run_summary_fragment(source: &str, owner_citation: Value) -> Value {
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
            "owner": {
                "schema_type": "string",
                "required": true,
                "citation": owner_citation,
            }
        }
    })
}

// ---------------------------------------------------------------------------
// Issue #131 end-to-end: committed and uncommitted repositories
// ---------------------------------------------------------------------------

fn issue131_scenario(committed: bool) {
    if committed && !git_available() {
        eprintln!("skipping issue131 committed test: git is not available");
        return;
    }
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    fs::write(repo.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::create_dir_all(repo.join("src")).expect("mkdir src");
    fs::write(repo.join("src/server.rs"), AXUM_SOURCE).expect("write source");
    if committed {
        git(repo, &["init", "-q"]);
        commit(repo, "initial");
    }

    nasca_json(&["init", repo_str(repo), "--repo", repo_str(repo), "--json"]);
    nasca_json(&["discover", "--repo", repo_str(repo), "--json"]);
    let batch = nasca_json(&[
        "next",
        "--repo",
        repo_str(repo),
        "--kind",
        "schema",
        "--json",
    ]);
    let claim_id = batch["claim_id"].as_str().expect("claim id").to_owned();

    // `owner` is not declared by the adapter, and its citation points at the
    // `id` line with a snippet that exists nowhere: it must be an ordinary
    // LLM draft and fail the gate, in both repository states.
    let owner_citation = json!({
        "file": "src/server.rs",
        "start_line": 6,
        "end_line": 6,
        "snippet": "    pub owner: String,",
    });
    let fragment = run_summary_fragment(AXUM_SOURCE, owner_citation);
    let submitted = submit_fragment(repo, &claim_id, &fragment);

    assert_eq!(submitted["kept"], 2, "{submitted}");
    assert_eq!(submitted["dropped"], 1, "{submitted}");
    assert_eq!(submitted["task_status"], "claimed", "{submitted}");
    let drops = submitted["drops"].as_array().expect("drops");
    assert_eq!(drops.len(), 1, "{submitted}");
    assert!(
        drops[0]["pointer"]
            .as_str()
            .is_some_and(|pointer| pointer.ends_with("/properties/owner")),
        "{submitted}"
    );
    assert_eq!(drops[0]["drop_reason"], "snippetMismatch", "{submitted}");

    // Adapter-declared properties (and the declaration) are still static and
    // recorded as gate-verified because their citations are structurally
    // valid.
    let kept = submitted["kept_elements"].as_array().expect("kept");
    let id = kept
        .iter()
        .find(|element| {
            element["pointer"]
                .as_str()
                .is_some_and(|pointer| pointer.ends_with("/properties/id"))
        })
        .unwrap_or_else(|| panic!("id not kept: {submitted}"));
    assert_eq!(id["evidence"], "static", "{submitted}");
    assert_eq!(id["gate_verified"], true, "{submitted}");
    let declaration = kept
        .iter()
        .find(|element| element["pointer"] == "/components/schemas/RunSummary")
        .unwrap_or_else(|| panic!("declaration not kept: {submitted}"));
    assert_eq!(declaration["evidence"], "static", "{submitted}");
    assert_eq!(declaration["gate_verified"], true, "{submitted}");

    // `verify` reports the same thing: the kept row is clean, and nothing
    // stale hides behind the unchanged-file shortcut.
    let verified = nasca_json(&["verify", "--repo", repo_str(repo), "--json"]);
    assert_eq!(
        verified["stale"].as_array().expect("stale").len(),
        0,
        "{verified}"
    );
    assert_eq!(verified["checked_elements"], 2, "{verified}");
    assert_eq!(verified["valid_elements"], 2, "{verified}");

    // `assemble --strict` succeeds (nothing is stale) and the invented field
    // never reaches the emitted spec.
    let assembled = nasca_json(&["assemble", "--repo", repo_str(repo), "--strict", "--json"]);
    assert_eq!(
        assembled["stale"].as_array().map(Vec::len).unwrap_or(0),
        0,
        "{assembled}"
    );
    let yaml = fs::read_to_string(repo.join("openapi.yaml")).expect("read openapi.yaml");
    assert!(yaml.contains("RunSummary"), "{yaml}");
    assert!(
        !yaml.contains("owner"),
        "invented field reached the spec: {yaml}"
    );
    let sidecar = fs::read_to_string(repo.join("evidence.json")).expect("read evidence.json");
    assert!(!sidecar.contains("/properties/owner"), "{sidecar}");
}

#[test]
fn issue131_undeclared_property_is_dropped_in_committed_repo() {
    issue131_scenario(true);
}

#[test]
fn issue131_undeclared_property_is_dropped_without_commits() {
    issue131_scenario(false);
}

// ---------------------------------------------------------------------------
// App-level cases
// ---------------------------------------------------------------------------

fn write_axum_repo(source: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().to_path_buf();
    fs::write(repo.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::create_dir_all(repo.join("src")).expect("mkdir src");
    fs::write(repo.join("src/server.rs"), source).expect("write source");
    (dir, repo)
}

fn citation_at(source: &str, needle: &str) -> Citation {
    let value = find_citation(source, "src/server.rs", needle);
    serde_json::from_value(value).expect("citation")
}

fn open_discovered(repo: &Path) -> App {
    let mut app = App::init(repo).expect("init workspace");
    app.discover_with_options(
        &[],
        DiscoverOptions::new().with_schemas(SchemaSelection::All),
    )
    .expect("discover");
    app
}

fn claim_schema(app: &mut App, name: &str) -> String {
    let batch = app.next(Some(TaskKind::Schema), 10).expect("claim schemas");
    assert!(
        batch.tasks.iter().any(|task| task.target_key == name),
        "schema task {name} not claimed: {:?}",
        batch.tasks
    );
    batch.claim_id
}

fn property(citation: Citation) -> PropertyDraft {
    PropertyDraft {
        constraints: nasca::core::fragment::Constraints::default(),
        pattern: None,
        nullable: false,
        schema_type: SchemaType::String,
        format: None,
        schema_ref: None,
        required: true,
        citation,
        description: None,
        properties: Default::default(),
        items: None,
    }
}

fn schema_fragment(
    name: &str,
    citation: Citation,
    properties: &[(&str, PropertyDraft)],
) -> SchemaFragment {
    SchemaFragment {
        constraints: nasca::core::fragment::Constraints::default(),
        schema_type: nasca::core::fragment::SchemaType::Object,
        task_id: format!("schema:{name}"),
        name: name.to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation,
        description: None,
        properties: properties
            .iter()
            .map(|(wire, draft)| ((*wire).to_owned(), draft.clone()))
            .collect(),
    }
}

fn kept_evidence(submitted: &nasca::app::SubmitResult, suffix: &str) -> (String, bool) {
    let element = submitted
        .kept_elements
        .iter()
        .find(|element| element.pointer.ends_with(suffix))
        .unwrap_or_else(|| panic!("{suffix} not kept: {submitted:?}"));
    (element.evidence.clone(), element.gate_verified)
}

#[test]
fn declared_rename_all_property_stays_static() {
    let source = r#"use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub run_id: u64,
}
"#;
    let (_dir, repo) = write_axum_repo(source);
    let mut app = open_discovered(&repo);
    let claim = claim_schema(&mut app, "RunSummary");
    let fragment = schema_fragment(
        "RunSummary",
        citation_at(source, "pub struct RunSummary {"),
        &[("runId", property(citation_at(source, "pub run_id: u64,")))],
    );
    let submitted = app
        .submit_fragment(&claim, &DraftFragment::Schema(fragment))
        .expect("submit schema");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
    assert_eq!(
        kept_evidence(&submitted, "/properties/runId"),
        ("static".to_owned(), true)
    );
}

#[test]
fn declared_static_property_with_invalid_citation_is_demoted_and_dropped() {
    let source = r#"use serde::Serialize;

#[derive(Serialize)]
pub struct RunSummary {
    pub id: String,
}
"#;
    let (_dir, repo) = write_axum_repo(source);
    let mut app = open_discovered(&repo);
    let claim = claim_schema(&mut app, "RunSummary");
    // `id` IS adapter-declared, so it would receive the static exemption; the
    // exemption still requires rules 1-4, and the edited snippet fails rule 3.
    let mut edited = citation_at(source, "pub id: String,");
    edited.snippet = "    pub id: u64,".to_owned();
    let fragment = schema_fragment(
        "RunSummary",
        citation_at(source, "pub struct RunSummary {"),
        &[("id", property(edited))],
    );
    let submitted = app
        .submit_fragment(&claim, &DraftFragment::Schema(fragment))
        .expect("submit schema");
    assert_eq!(submitted.dropped, 1, "{submitted:?}");
    assert!(
        submitted
            .drops
            .iter()
            .any(|drop| drop.pointer.ends_with("/properties/id")
                && drop.drop_reason == "snippetMismatch"),
        "{submitted:?}"
    );
    // The declaration's own citation is intact: it stays static and records
    // gate passage.
    assert_eq!(
        kept_evidence(&submitted, "/components/schemas/RunSummary"),
        ("static".to_owned(), true)
    );
}

#[test]
fn external_flatten_property_with_valid_citation_is_kept_as_cited() {
    let source = r#"use serde::Serialize;
use std::collections::HashMap;

#[derive(Serialize)]
pub struct RunSummary {
    pub id: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}
"#;
    let (_dir, repo) = write_axum_repo(source);
    let mut app = open_discovered(&repo);
    let claim = claim_schema(&mut app, "RunSummary");
    let fragment = schema_fragment(
        "RunSummary",
        citation_at(source, "pub struct RunSummary {"),
        &[
            ("id", property(citation_at(source, "pub id: String,"))),
            (
                "extra",
                property(citation_at(
                    source,
                    "pub extra: HashMap<String, serde_json::Value>,",
                )),
            ),
        ],
    );
    let submitted = app
        .submit_fragment(&claim, &DraftFragment::Schema(fragment))
        .expect("submit schema");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
    // An external flatten shape has no adapter metadata: it is an ordinary
    // draft and earns `cited`, never the structural static exemption.
    assert_eq!(
        kept_evidence(&submitted, "/properties/extra"),
        ("cited".to_owned(), true)
    );
}

#[test]
fn external_flatten_property_with_invalid_citation_is_dropped() {
    let source = r#"use serde::Serialize;
use std::collections::HashMap;

#[derive(Serialize)]
pub struct RunSummary {
    pub id: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}
"#;
    let (_dir, repo) = write_axum_repo(source);
    let mut app = open_discovered(&repo);
    let claim = claim_schema(&mut app, "RunSummary");
    // Same line as `id`, but the snippet claims a line that is not there.
    let mut bogus = citation_at(source, "pub id: String,");
    bogus.snippet = "    pub extra: HashMap<String, serde_json::Value>,".to_owned();
    let fragment = schema_fragment(
        "RunSummary",
        citation_at(source, "pub struct RunSummary {"),
        &[
            ("id", property(citation_at(source, "pub id: String,"))),
            ("extra", property(bogus)),
        ],
    );
    let submitted = app
        .submit_fragment(&claim, &DraftFragment::Schema(fragment))
        .expect("submit schema");
    assert_eq!(submitted.dropped, 1, "{submitted:?}");
    assert!(
        submitted
            .drops
            .iter()
            .any(|drop| drop.pointer.ends_with("/properties/extra")
                && drop.drop_reason == "snippetMismatch"),
        "{submitted:?}"
    );
}

#[test]
fn nested_inline_rename_all_field_must_cite_its_wire_name() {
    // Adapter property metadata is flat per top-level property, so a nested
    // inline field never qualifies for the static exemption. Its anchor is the
    // wire-name token from the pointer: under a container `rename_all` a
    // citation of the Rust declaration line does not contain that wire name
    // and the field is dropped -- the documented consequence of not extending
    // the metadata to nested fields.
    let source = r#"use serde::Serialize;

#[derive(Serialize)]
pub struct Outer {
    pub inner: Inner,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inner {
    pub field_one: String,
    pub plain: String,
}
"#;
    let (_dir, repo) = write_axum_repo(source);
    let mut app = open_discovered(&repo);
    let claim = claim_schema(&mut app, "Outer");
    let mut inner_draft = PropertyDraft {
        constraints: nasca::core::fragment::Constraints::default(),
        pattern: None,
        nullable: false,
        schema_type: SchemaType::Object,
        format: None,
        schema_ref: None,
        required: true,
        citation: citation_at(source, "pub inner: Inner,"),
        description: None,
        properties: Default::default(),
        items: None,
    };
    inner_draft.properties.insert(
        "fieldOne".to_owned(),
        PropertyDraft {
            schema_type: SchemaType::String,
            format: None,
            schema_ref: None,
            citation: citation_at(source, "pub field_one: String,"),
            ..property(citation_at(source, "pub field_one: String,"))
        },
    );
    inner_draft.properties.insert(
        "plain".to_owned(),
        PropertyDraft {
            schema_type: SchemaType::String,
            format: None,
            schema_ref: None,
            citation: citation_at(source, "pub plain: String,"),
            ..property(citation_at(source, "pub plain: String,"))
        },
    );
    let fragment = schema_fragment(
        "Outer",
        citation_at(source, "pub struct Outer {"),
        &[("inner", inner_draft)],
    );
    let submitted = app
        .submit_fragment(&claim, &DraftFragment::Schema(fragment))
        .expect("submit schema");
    assert_eq!(submitted.dropped, 1, "{submitted:?}");
    assert!(
        submitted.drops.iter().any(|drop| {
            drop.pointer
                .ends_with("/properties/inner/properties/fieldOne")
                && drop.drop_reason == "anchorMismatch"
        }),
        "{submitted:?}"
    );
    // A nested field whose wire name is the declaration identifier anchors
    // normally and is kept as an ordinary cited draft.
    assert_eq!(
        kept_evidence(&submitted, "/properties/inner/properties/plain"),
        ("cited".to_owned(), true)
    );
    // The top-level property is adapter-declared and stays static.
    assert_eq!(
        kept_evidence(&submitted, "/properties/inner"),
        ("static".to_owned(), true)
    );
}

#[test]
fn legacy_row_without_gate_verified_is_reverified_even_when_files_unchanged() {
    if !git_available() {
        eprintln!("skipping issue131 legacy test: git is not available");
        return;
    }
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    fs::write(repo.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::create_dir_all(repo.join("src")).expect("mkdir src");
    fs::write(repo.join("src/server.rs"), AXUM_SOURCE).expect("write source");
    git(repo, &["init", "-q"]);
    commit(repo, "initial");

    let mut app = App::init(repo).expect("init workspace");
    app.discover_with_options(
        &[],
        DiscoverOptions::new().with_schemas(SchemaSelection::All),
    )
    .expect("discover");
    let claim = claim_schema(&mut app, "RunSummary");
    let fragment = SchemaFragment {
        constraints: nasca::core::fragment::Constraints::default(),
        schema_type: nasca::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation: citation_at(AXUM_SOURCE, "pub struct RunSummary {"),
        description: None,
        properties: [(
            "id".to_owned(),
            property(citation_at(AXUM_SOURCE, "pub id: String,")),
        )]
        .into_iter()
        .collect(),
    };
    let submitted = app
        .submit_fragment(&claim, &DraftFragment::Schema(fragment))
        .expect("submit schema");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
    assert!(
        submitted
            .kept_elements
            .iter()
            .all(|element| element.gate_verified),
        "fresh submission must record gate passage: {submitted:?}"
    );

    // Simulate a row written before #131: no `gate_verified` field (serde
    // default false) and a stored snippet that no longer matches the
    // unchanged working tree. Only a full re-verification can catch it.
    let store = app.store_mut().expect("store");
    let mut row = store
        .get_verified_fragment("schema:RunSummary")
        .expect("get row")
        .expect("row");
    let mut evidence: FragmentEvidence =
        serde_json::from_str(&row.evidence_json).expect("parse evidence");
    for record in &mut evidence.kept {
        record.gate_verified = false;
        if record.pointer.ends_with("/properties/id") {
            let citation = record.citation.as_mut().expect("id citation");
            citation.snippet = "    pub id: u64,".to_owned();
        }
    }
    row.evidence_json = serde_json::to_string(&evidence).expect("serialize evidence");
    store
        .upsert_verified_fragment(&row)
        .expect("upsert legacy row");

    let verified = app.verify().expect("verify");
    let stale = verified
        .stale
        .iter()
        .find(|stale| stale.pointer.ends_with("/properties/id"))
        .unwrap_or_else(|| panic!("legacy row was not re-verified: {verified:?}"));
    assert_eq!(stale.drop_reason, "snippetMismatch", "{verified:?}");
}
