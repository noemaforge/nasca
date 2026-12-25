//! Regression tests for issue #156: a serde tagged enum was projected as a
//! flat union of every variant's fields, with variant fields claimed required
//! and the tag/content discriminator unanchorable in portable verification.
//!
//! The schema contract has no `oneOf` element, so the flat projection can only
//! over-approximate a tagged union. These tests pin what it must still get
//! right: the tag stays a required discriminator, variant fields are never
//! required, no variant-name pseudo-properties are invented, and the
//! tag/content wire names anchor their serde attribute in both workspace and
//! portable verification.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::adapters::{AdapterDiscovery, FrameworkAdapter, RustAxumAdapter};
use nasca::app::{App, DiscoverOptions, SchemaSelection};
use nasca::core::fragment::{
    Citation, DraftFragment, PropertyDraft, SchemaFragment, SchemaType, SourceKind,
};
use nasca::io::citation_reader::identifier_anchor_matches;
use nasca::io::store::TaskKind;
use serde_json::Value;
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");

const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.8"
serde = { version = "1", features = ["derive"] }
"#;

const ENUM_SOURCE: &str = r#"use axum::{routing::get, Json, Router};
use serde::Serialize;

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QuestionInput {
    Question { prompt: String, options: Vec<String> },
    Answer { response: String },
    Skip,
}

pub fn build() -> Router {
    Router::new().route("/api/questions", get(ask))
}

async fn ask() -> Json<QuestionInput> {
    Json(QuestionInput::Skip)
}
"#;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn write_repo(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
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

fn discover(repo: &Path) -> AdapterDiscovery {
    RustAxumAdapter.discover(repo, &[]).expect("discover")
}

fn git_ceiling() -> PathBuf {
    let temp = std::env::temp_dir();
    fs::canonicalize(&temp).unwrap_or(temp)
}

fn nasca_json(args: &[&str]) -> (Value, Option<i32>) {
    let output: Output = Command::new(BIN)
        .args(args)
        .env("GIT_CEILING_DIRECTORIES", git_ceiling())
        .output()
        .expect("spawn nasca");
    let value: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "nasca {args:?} stdout is not JSON ({err}): stdout {}, stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (value, output.status.code())
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create target dir");
    for entry in fs::read_dir(from).expect("read dir") {
        let entry = entry.expect("dir entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("file type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy file");
        }
    }
}

// ---------------------------------------------------------------------------
// Adapter projection
// ---------------------------------------------------------------------------

#[test]
fn internally_tagged_fields_are_optional_and_variant_keys_are_not_invented() {
    let (_dir, repo) = write_repo(&[("Cargo.toml", AXUM_CARGO), ("src/server.rs", ENUM_SOURCE)]);
    let discovery = discover(&repo);
    let schema = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "QuestionInput")
        .expect("QuestionInput schema");

    let kind = &schema.property_metadata["kind"];
    assert!(kind.required);
    assert_eq!(kind.schema_type, SchemaType::String);

    for field in ["prompt", "options", "response"] {
        let property = &schema.property_metadata[field];
        assert!(
            !property.required,
            "{field} only exists for one tag value and must not be required"
        );
        assert!(schema.property_spans.contains_key(field));
    }
    // Variant names are tag values, not wire properties.
    for variant in ["question", "answer", "skip"] {
        assert!(
            !schema.property_metadata.contains_key(variant),
            "invented variant-key property {variant}"
        );
    }
}

#[test]
fn serde_tag_and_content_names_anchor_their_attribute() {
    assert!(identifier_anchor_matches(
        "#[serde(tag = \"kind\")]",
        "kind"
    ));
    assert!(identifier_anchor_matches(
        "#[serde(tag = \"type\", content = \"data\")]",
        "data"
    ));
    // Ordinary strings and non-wire serde keys still never anchor.
    assert!(!identifier_anchor_matches(
        "#[serde(alias = \"kind\")]",
        "kind"
    ));
    assert!(!identifier_anchor_matches(
        "let message = \"kind\";",
        "kind"
    ));
}

// ---------------------------------------------------------------------------
// End-to-end: workspace and portable verification agree on the tag anchor
// ---------------------------------------------------------------------------

fn property(citation: Citation, required: bool) -> PropertyDraft {
    PropertyDraft {
        constraints: nasca::core::fragment::Constraints::default(),
        pattern: None,
        schema_type: SchemaType::String,
        format: None,
        schema_ref: None,
        required,
        nullable: false,
        citation,
        description: None,
        properties: Default::default(),
        items: None,
    }
}

#[test]
fn portable_verify_anchors_the_serde_tag_property() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join("src")).expect("repo dirs");
    fs::write(repo.join("Cargo.toml"), AXUM_CARGO).expect("cargo");
    fs::write(repo.join("src/server.rs"), ENUM_SOURCE).expect("source");

    // Real adapter metadata decides the citations the fragment claims.
    let discovery = discover(&repo);
    let schema = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "QuestionInput")
        .expect("QuestionInput schema");
    let declaration = schema.declaration_span.clone();
    let prompt = schema.property_spans["prompt"].clone();

    let mut app = App::init(&repo).expect("init");
    app.discover_with_options(
        &[],
        DiscoverOptions::new().with_schemas(SchemaSelection::All),
    )
    .expect("discover");
    let batch = app.next(Some(TaskKind::Schema), 10).expect("claim");
    let claim_id = batch.claim_id.clone();
    let fragment = SchemaFragment {
        constraints: nasca::core::fragment::Constraints::default(),
        schema_type: nasca::core::fragment::SchemaType::Object,
        task_id: "schema:QuestionInput".to_owned(),
        name: "QuestionInput".to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation: declaration.clone(),
        description: None,
        properties: [
            ("kind".to_owned(), property(declaration, true)),
            ("prompt".to_owned(), property(prompt, false)),
        ]
        .into_iter()
        .collect(),
    };
    let submitted = app
        .submit_fragment(&claim_id, &DraftFragment::Schema(fragment))
        .expect("submit");
    assert_eq!(submitted.drops.len(), 0, "{submitted:?}");
    assert_eq!(submitted.task_status, "done");

    let assembled = app.assemble(false).expect("assemble");
    assert!(assembled.stale.is_empty(), "{:?}", assembled.stale);

    // Workspace verification passes the schema (the deterministic-static
    // exemption used to be the only reason it did).
    let (workspace, _) = nasca_json(&["verify", "--repo", repo.to_str().unwrap(), "--json"]);
    assert_eq!(workspace["stale"], serde_json::json!([]), "{workspace}");

    // Portable verification re-checks the anchor against the checkout with no
    // workspace: `kind` must anchor on `#[serde(tag = "kind")]`.
    let portable = dir.path().join("portable");
    fs::create_dir_all(&portable).expect("portable dir");
    fs::write(portable.join("openapi.yaml"), &assembled.yaml).expect("spec");
    fs::write(portable.join("evidence.json"), &assembled.evidence_json).expect("evidence");
    fs::write(portable.join("Cargo.toml"), AXUM_CARGO).expect("cargo copy");
    copy_tree(&repo.join("src"), &portable.join("src"));
    assert!(!portable.join(".nasca").exists());

    let (report, _) = nasca_json(&[
        "verify",
        "--spec",
        portable.join("openapi.yaml").to_str().expect("spec path"),
        "--evidence",
        portable
            .join("evidence.json")
            .to_str()
            .expect("evidence path"),
        "--repo",
        portable.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(report["stale"], serde_json::json!([]), "{report}");
    assert_eq!(
        report["missing_evidence"],
        serde_json::json!([]),
        "{report}"
    );
    assert_eq!(report["orphan_evidence"], serde_json::json!([]), "{report}");
}
