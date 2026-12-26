//! Regression tests for issue #154: portable verification flagged
//! wire-renamed static properties as stale.
//!
//! Workspace verification keeps adapter-declared static elements even when
//! the identifier anchor does not match (the documented deterministic-static
//! exemption), but portable verification (`verify --spec --evidence`) has no
//! workspace metadata and re-checks the anchor unconditionally. A Go struct
//! field `CharacterIDs []string \`json:"character_ids"\`` or a Pydantic field
//! `name: str = Field(alias="fullName")` therefore failed with
//! `anchorMismatch` in portable mode even though the wire name is literally
//! present in the cited span.
//!
//! The identifier anchor now accepts the wire name in each framework's rename
//! position: Go `json:"<name>"` struct tags and Pydantic `alias="<name>"`
//! keyword arguments of `Field`/`Query`/`Path`/`Header`/`Cookie`/`Body`/
//! `Form`/`File` calls.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::adapters::{
    AdapterDiscovery, AdapterProperty, FastApiAdapter, FrameworkAdapter, GoAdapter, RustAxumAdapter,
};
use nasca::app::{App, DiscoverOptions, SchemaSelection};
use nasca::core::fragment::{Citation, DraftFragment, PropertyDraft, SchemaFragment, SourceKind};
use nasca::io::store::TaskKind;
use serde_json::Value;
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");

const GO_SOURCE: &str = r#"package main

import "net/http"

type Beat struct {
	CharacterIDs []string `json:"character_ids"`
	Name         string   `json:"name,omitempty"`
}

func getBeat(w http.ResponseWriter, r *http.Request) {
	_ = Beat{}
}

func main() {
	mux := http.NewServeMux()
	mux.HandleFunc("GET /api/beats/{id}", getBeat)
	_ = mux
}
"#;

const FASTAPI_SOURCE: &str = r#"from typing import Annotated

from fastapi import FastAPI
from pydantic import BaseModel, Field

app = FastAPI()


class Order(BaseModel):
    name: str = Field(alias="fullName")
    nickname: Annotated[str, Field(alias="nickName")]


@app.get("/orders")
def list_orders() -> Order:
    return Order(name="x", nickname="y")
"#;

const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.8"
serde = { version = "1", features = ["derive"] }
"#;

const AXUM_RENAME_ALL_SOURCE: &str = r#"use axum::{routing::get, Json, Router};
use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub run_id: String,
    pub created_at: String,
    pub http_server: String,
}

pub fn build() -> Router {
    Router::new().route("/api/runs", get(get_runs))
}

async fn get_runs() -> Json<RunSummary> {
    Json(RunSummary {
        run_id: "run".to_owned(),
        created_at: "now".to_owned(),
        http_server: "http".to_owned(),
    })
}
"#;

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

fn property_from_metadata(meta: &AdapterProperty, citation: Citation) -> PropertyDraft {
    PropertyDraft {
        constraints: nasca::core::fragment::Constraints::default(),
        pattern: None,
        schema_type: meta.schema_type,
        format: None,
        schema_ref: None,
        required: meta.required,
        nullable: meta.nullable.unwrap_or(false),
        citation: citation.clone(),
        description: None,
        properties: Default::default(),
        items: meta.item_type.map(|item_type| {
            Box::new(PropertyDraft {
                constraints: nasca::core::fragment::Constraints::default(),
                pattern: None,
                schema_type: item_type,
                format: None,
                schema_ref: None,
                required: false,
                nullable: false,
                citation,
                description: None,
                properties: Default::default(),
                items: None,
            })
        }),
    }
}

/// Submit a schema fragment built from the adapter's own spans and property
/// metadata, assemble, and assert portable verification reports no stale
/// elements.
fn assert_portable_verify_clean(
    repo: &Path,
    discovery: &AdapterDiscovery,
    schema_name: &str,
    properties: &[&str],
) {
    let schema = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == schema_name)
        .unwrap_or_else(|| panic!("missing schema {schema_name}"));
    let declaration = schema.declaration_span.clone();

    let mut app = App::init(repo).expect("init");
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
        task_id: format!("schema:{schema_name}"),
        name: schema_name.to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation: declaration.clone(),
        description: None,
        properties: properties
            .iter()
            .map(|wire| {
                let span = schema
                    .property_spans
                    .get(*wire)
                    .unwrap_or_else(|| panic!("missing property span for {wire}"));
                let meta = schema
                    .property_metadata
                    .get(*wire)
                    .unwrap_or_else(|| panic!("missing property metadata for {wire}"));
                (
                    (*wire).to_owned(),
                    property_from_metadata(meta, span.clone()),
                )
            })
            .collect(),
    };
    let submitted = app
        .submit_fragment(&claim_id, &DraftFragment::Schema(fragment))
        .expect("submit");
    assert_eq!(submitted.drops.len(), 0, "{submitted:?}");
    assert_eq!(submitted.task_status, "done");

    let assembled = app.assemble(false).expect("assemble");
    assert!(assembled.stale.is_empty(), "{:?}", assembled.stale);

    // Workspace verification passes.
    let (workspace, _) = nasca_json(&["verify", "--repo", repo.to_str().unwrap(), "--json"]);
    assert_eq!(workspace["stale"], serde_json::json!([]), "{workspace}");

    // Portable verification re-checks the anchor with no workspace: the wire
    // name must anchor on the framework's rename position in the cited span.
    let portable = tempfile::tempdir().expect("portable tempdir");
    let portable = portable.path();
    fs::write(portable.join("openapi.yaml"), &assembled.yaml).expect("spec");
    fs::write(portable.join("evidence.json"), &assembled.evidence_json).expect("evidence");
    for entry in fs::read_dir(repo).expect("read repo") {
        let entry = entry.expect("entry");
        let name = entry.file_name();
        if name == ".nasca" {
            continue;
        }
        let target = portable.join(&name);
        if entry.file_type().expect("type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy file");
        }
    }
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
    assert_eq!(report["valid"], report["checked"], "{report}");
    assert!(
        report["checked"].as_u64().unwrap_or(0) >= properties.len() as u64,
        "{report}"
    );
}

#[test]
fn portable_verify_anchors_go_json_tag_wire_names() {
    let (_dir, repo) = write_repo(&[
        ("go.mod", "module example.com/app\n"),
        ("main.go", GO_SOURCE),
    ]);
    let discovery = GoAdapter.discover(&repo, &[]).expect("discover");
    let beat = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "Beat")
        .expect("Beat schema");
    assert_eq!(
        beat.property_metadata["character_ids"].rust_name,
        "CharacterIDs"
    );
    assert_eq!(beat.property_metadata["name"].rust_name, "Name");

    assert_portable_verify_clean(&repo, &discovery, "Beat", &["character_ids", "name"]);
}

#[test]
fn portable_verify_anchors_pydantic_field_alias_wire_names() {
    let (_dir, repo) = write_repo(&[("main.py", FASTAPI_SOURCE)]);
    let discovery = FastApiAdapter.discover(&repo, &[]).expect("discover");
    let order = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "Order")
        .expect("Order schema");
    assert_eq!(order.property_metadata["fullName"].rust_name, "name");
    assert_eq!(order.property_metadata["nickName"].rust_name, "nickname");

    assert_portable_verify_clean(&repo, &discovery, "Order", &["fullName", "nickName"]);
}

#[test]
fn portable_verify_anchors_serde_rename_all_wire_names() {
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", AXUM_RENAME_ALL_SOURCE),
    ]);
    let discovery = RustAxumAdapter.discover(&repo, &[]).expect("discover");
    let summary = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "RunSummary")
        .expect("RunSummary schema");
    for (wire, declared) in [
        ("runId", "run_id"),
        ("createdAt", "created_at"),
        ("httpServer", "http_server"),
    ] {
        assert_eq!(summary.property_metadata[wire].rust_name, declared);
    }

    assert_portable_verify_clean(
        &repo,
        &discovery,
        "RunSummary",
        &["runId", "createdAt", "httpServer"],
    );
}
