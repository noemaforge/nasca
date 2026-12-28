//! End-to-end tests for issue #107: `nasca changes` produces an
//! evidence-aware contract change report between two git revisions.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tempfile::tempdir;

pub(super) use crate::harness::{git, git_available, hermetic_git, nasca, nasca_json, repo_str};

/// A binary path that never exists: forces the built-in Nasca diff so tests
/// do not depend on an installed `vimanam`.
pub(super) const NO_VIMANAM: &str = "/nonexistent/nasca-test-vimanam";

pub(super) const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.8"
serde = { version = "1", features = ["derive"] }
"#;

pub(super) const AXUM_SOURCE: &str = r#"use axum::{Router, routing::get, Json};

pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(list_runs))
}

pub(super) async fn list_runs() -> Json<&'static str> {
    Json("[]")
}
"#;

pub(super) const BASE_SPEC: &str = r##"openapi: "3.1.0"
info:
  title: Users API
  version: "1.0.0"
paths:
  /users/{id}:
    get:
      operationId: getUser
      parameters:
        - name: id
          in: path
          required: true
          schema:
            type: string
      responses:
        "200":
          description: ok
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/User"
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
  /health:
    get:
      operationId: health
      responses:
        "200":
          description: ok
  /widgets:
    get:
      operationId: listWidgets
      responses:
        "200":
          description: ok
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/Widget"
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
    Widget:
      type: object
      required: [id]
      properties:
        id:
          type: string
"##;

pub(super) const NEW_SPEC: &str = r##"openapi: "3.1.0"
info:
  title: Users API
  version: "1.0.0"
paths:
  /users/{id}:
    get:
      operationId: getUser
      parameters:
        - name: id
          in: path
          required: true
          schema:
            type: string
        - name: verbose
          in: query
          required: true
          schema:
            type: boolean
      responses:
        "201":
          description: created
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/User"
    delete:
      operationId: deleteUser
      responses:
        "204":
          description: deleted
  /people:
    get:
      operationId: listUsers
      responses:
        "200":
          description: ok
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/User"
  /widgets:
    get:
      operationId: listWidgets
      responses:
        "200":
          description: ok
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/Gadget"
components:
  schemas:
    User:
      type: object
      required: [id]
      properties:
        id:
          type: integer
    Gadget:
      type: object
      required: [id]
      properties:
        id:
          type: string
"##;

pub(super) fn base_evidence() -> Value {
    json!({
        "format_version": "1.0",
        "elements": {
            "/paths/GET ~1users~1{id}": {"evidence": "cited", "citation": {"file": "src/server.rs", "start_line": 10, "end_line": 10}},
            "/paths/GET ~1users~1{id}/parameters/0": {"evidence": "cited", "citation": {"file": "src/server.rs", "start_line": 12, "end_line": 12}},
            "/paths/GET ~1users~1{id}/responses/200": {"evidence": "cited", "citation": {"file": "src/server.rs", "start_line": 18, "end_line": 18}},
            "/paths/GET ~1users": {"evidence": "cited", "citation": {"file": "src/server.rs", "start_line": 30, "end_line": 30}},
            "/paths/GET ~1health": {"evidence": "cited", "citation": {"file": "src/server.rs", "start_line": 40, "end_line": 40}},
            "/paths/GET ~1widgets": {"evidence": "cited", "citation": {"file": "src/server.rs", "start_line": 50, "end_line": 50}},
            "/components/schemas/User": {"evidence": "static", "citation": {"file": "src/users.rs", "start_line": 4, "end_line": 4}},
            "/components/schemas/User/properties/id": {"evidence": "cited", "citation": {"file": "src/users.rs", "start_line": 5, "end_line": 5}},
            "/components/schemas/User/properties/email": {"evidence": "observed:12", "citation": {"file": "src/users.rs", "start_line": 6, "end_line": 6}},
            "/components/schemas/Widget": {"evidence": "static", "citation": {"file": "src/widgets.rs", "start_line": 4, "end_line": 4}}
        }
    })
}

pub(super) fn new_evidence() -> Value {
    json!({
        "format_version": "1.0",
        "elements": {
            "/paths/GET ~1users~1{id}": {"evidence": "cited", "citation": {"file": "src/server.rs", "start_line": 11, "end_line": 11}},
            "/paths/GET ~1users~1{id}/parameters/0": {"evidence": "cited", "citation": {"file": "src/server.rs", "start_line": 12, "end_line": 12}},
            "/paths/GET ~1users~1{id}/parameters/1": {"evidence": "cited", "citation": {"file": "src/server.rs", "start_line": 13, "end_line": 13}},
            "/paths/GET ~1users~1{id}/responses/201": {"evidence": "cited", "citation": {"file": "src/server.rs", "start_line": 19, "end_line": 19}},
            "/paths/DELETE ~1users~1{id}": {"evidence": "cited", "citation": {"file": "src/server.rs", "start_line": 60, "end_line": 60}},
            "/paths/GET ~1people": {"evidence": "cited", "citation": {"file": "src/server.rs", "start_line": 31, "end_line": 31}},
            "/paths/GET ~1widgets": {"evidence": "cited", "citation": {"file": "src/server.rs", "start_line": 51, "end_line": 51}},
            "/components/schemas/User": {"evidence": "static", "citation": {"file": "src/users.rs", "start_line": 4, "end_line": 4}},
            "/components/schemas/User/properties/id": {"evidence": "cited", "citation": {"file": "src/users.rs", "start_line": 7, "end_line": 7}},
            "/components/schemas/Gadget": {"evidence": "static", "citation": {"file": "src/widgets.rs", "start_line": 4, "end_line": 4}}
        }
    })
}

pub(super) fn commit(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

pub(super) fn changes(repo: &Path, from: &str, to: &str) -> Value {
    nasca_json(&[
        "changes",
        "--repo",
        repo_str(repo),
        "--from",
        from,
        "--to",
        to,
        "--spec",
        "openapi.yaml",
        "--vimanam",
        NO_VIMANAM,
        "--json",
    ])
}

pub(super) fn write_spec_pair(repo: &Path, spec: &str, evidence: &Value) {
    fs::write(repo.join("openapi.yaml"), spec).expect("write spec");
    fs::write(
        repo.join("evidence.json"),
        serde_json::to_vec_pretty(evidence).expect("evidence json"),
    )
    .expect("write evidence");
}

/// Git repo with a base commit (old contract) and a new commit (new contract).
pub(super) fn spec_repo() -> (tempfile::TempDir, PathBuf, String, String) {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().to_path_buf();
    git(&repo, &["init", "-q"]);
    write_spec_pair(&repo, BASE_SPEC, &base_evidence());
    let from = commit(&repo, "base");
    write_spec_pair(&repo, NEW_SPEC, &new_evidence());
    let to = commit(&repo, "new");
    (dir, repo, from, to)
}

pub(super) fn find<'a>(report: &'a Value, kind: &str, pointer: &str) -> &'a Value {
    report["changes"]
        .as_array()
        .expect("changes")
        .iter()
        .find(|change| change["kind"] == kind && change["pointer"] == pointer)
        .unwrap_or_else(|| panic!("missing change {kind} at {pointer}: {report}"))
}

pub(super) fn citation_line(change: &Value, field: &str) -> Option<u64> {
    change[field]["citation"]["start_line"].as_u64()
}
