//! End-to-end tests for issue #105: `nasca refresh` incrementally reconciles
//! the workspace with source changes since a git ref.

use std::fs;
use std::path::PathBuf;

use nasca::app::{App, FragmentEvidence, TaskPayload};
use serde_json::json;
use tempfile::tempdir;

use super::helpers::*;

#[test]
fn issue105_unchanged_sources_requeue_nothing() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, sha) = init_repo(AXUM_SOURCE);
    let submitted = submit_schema(&repo, AXUM_SOURCE);
    assert_eq!(submitted["task_status"], "done", "{submitted}");
    let summary = refresh(&repo, &[]);
    assert_eq!(summary["since"], sha);
    assert_eq!(summary["since_commit"], sha);
    assert_eq!(summary["head"], sha);
    assert_eq!(summary["pinned_commit"], sha);
    assert_eq!(summary["repinned"], false);
    assert_eq!(summary["dry_run"], false);
    assert!(strings(&summary, "changed_files").is_empty());
    assert!(strings(&summary, "tasks_requeued").is_empty());
    assert!(strings(&summary, "tasks_enqueued").is_empty());
    assert!(strings(&summary, "tasks_removed").is_empty());
    assert!(strings(&summary, "changed_schemas").is_empty());
    assert_eq!(summary["invalidated_citations"], 0);
    // The verified operation was reused untouched.
    assert_eq!(summary["unaffected_operations"], 1);
    // The pin does not move without --repin.
    assert_eq!(pinned(&repo), sha);
}

#[test]
fn issue105_source_change_requeues_affected_task() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, sha) = init_repo(AXUM_SOURCE);
    // Change one property's type: its citation no longer matches, so the
    // schema task is stale and requeued.
    let submitted = submit_schema(&repo, AXUM_SOURCE);
    assert_eq!(submitted["task_status"], "done", "{submitted}");
    let changed = AXUM_SOURCE.replace("pub id: String,", "pub id: u64,");
    assert_ne!(changed, AXUM_SOURCE);
    fs::write(repo.join("src/server.rs"), &changed).expect("write change");
    let summary = refresh(&repo, &[]);
    assert_eq!(summary["since"], sha);
    assert!(strings(&summary, "changed_files").contains(&"src/server.rs".to_owned()));
    assert!(summary["invalidated_citations"].as_u64().unwrap_or(0) > 0);
    assert!(
        !summary["stale_elements"]
            .as_array()
            .expect("stale")
            .is_empty()
    );
    assert!(
        strings(&summary, "tasks_requeued")
            .iter()
            .any(|id| id == "requeue:RunSummary"),
        "{summary}"
    );

    let app = App::open(&repo).expect("open");
    let requeue = app
        .store()
        .expect("store")
        .get_task("requeue:RunSummary")
        .expect("get")
        .expect("requeue row");
    assert_eq!(requeue.status.as_str(), "pending");
    match TaskPayload::from_json(requeue.payload_json.as_deref().expect("payload")).expect("parse")
    {
        TaskPayload::Requeue(payload) => {
            assert_eq!(
                payload.canonical_task_id.as_deref(),
                Some("schema:RunSummary")
            );
        }
        other => panic!("expected requeue payload, got {other:?}"),
    }

    // A second refresh with no further change does not duplicate the requeue.
    let before = app.store().expect("store").count_tasks().expect("count");
    drop(app);
    let again = refresh(&repo, &[]);
    assert!(strings(&again, "tasks_requeued").is_empty(), "{again}");
    let app = App::open(&repo).expect("open");
    assert_eq!(
        app.store().expect("store").count_tasks().expect("count"),
        before
    );
}

#[test]
fn issue105_moved_declaration_is_relocated_not_requeued() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    let submitted = submit_schema(&repo, AXUM_SOURCE);
    assert_eq!(submitted["task_status"], "done", "{submitted}");
    // Insert two lines above the struct so the exact snippet moves down.
    let moved = AXUM_SOURCE.replace(
        "#[derive(Debug, Serialize)]\npub struct RunSummary",
        "// a comment\n// another comment\n#[derive(Debug, Serialize)]\npub struct RunSummary",
    );
    assert_ne!(moved, AXUM_SOURCE);
    fs::write(repo.join("src/server.rs"), &moved).expect("write change");
    let summary = refresh(&repo, &[]);
    assert!(strings(&summary, "changed_files").contains(&"src/server.rs".to_owned()));
    assert!(
        summary["relocated_citations"].as_u64().unwrap_or(0) > 0,
        "{summary}"
    );
    assert_eq!(summary["invalidated_citations"], 0, "{summary}");
    assert!(strings(&summary, "tasks_requeued").is_empty(), "{summary}");
    assert_eq!(strings(&summary, "changed_schemas"), ["RunSummary"]);

    // The relocated citation is persisted in the stored evidence.
    let app = App::open(&repo).expect("open");
    let row = app
        .store()
        .expect("store")
        .get_verified_fragment("schema:RunSummary")
        .expect("get")
        .expect("row");
    let evidence: FragmentEvidence = serde_json::from_str(&row.evidence_json).expect("evidence");
    let declaration = evidence
        .kept
        .iter()
        .find(|record| record.pointer == "/components/schemas/RunSummary")
        .expect("declaration record");
    let citation = declaration.citation.as_ref().expect("citation");
    assert!(citation.start_line > 1, "{citation:?}");
}

#[test]
fn issue105_removed_handler_retires_route() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    // Verify the route first so retirement has a kept fragment to audit.
    let claim_id = claim(&repo, "route");
    let fragment = json!({
        "kind": "route",
        "task_id": "route:GET /api/runs",
        "method": "GET",
        "path": "/api/runs",
        "transport": "http",
        "operation_citation": find_citation(
            AXUM_SOURCE,
            "src/server.rs",
            ".route(\"/api/runs\", get(get_runs))",
        ),
        "handler_citation": find_citation(AXUM_SOURCE, "src/server.rs", "async fn get_runs()"),
        "parameters": [],
        "responses": {
            "200": {
                "content_type": "application/json",
                "headers": {},
                "citation": find_citation(AXUM_SOURCE, "src/server.rs", "Json(RunSummary { id:"),
            }
        }
    });
    let submitted = submit_fragment(&repo, &claim_id, &fragment);
    assert_eq!(submitted["task_status"], "done", "{submitted}");

    let removed = AXUM_SOURCE
        .replace("        .route(\"/api/runs\", get(get_runs))\n", "")
        .replace(
            "async fn get_runs() -> Json<RunSummary> {\n    Json(RunSummary { id: \"run\".to_owned() })\n}\n",
            "",
        );
    assert_ne!(removed, AXUM_SOURCE);
    fs::write(repo.join("src/server.rs"), &removed).expect("write change");
    let summary = refresh(&repo, &[]);
    assert!(
        strings(&summary, "removed_routes").contains(&"GET /api/runs".to_owned()),
        "{summary}"
    );
    assert!(
        strings(&summary, "tasks_removed").contains(&"route:GET /api/runs".to_owned()),
        "{summary}"
    );

    let app = App::open(&repo).expect("open");
    let store = app.store().expect("store");
    let route = store
        .get_task("route:GET /api/runs")
        .expect("get")
        .expect("route row");
    assert_eq!(route.status.as_str(), "excluded");
    match TaskPayload::from_json(route.payload_json.as_deref().expect("payload")).expect("parse") {
        TaskPayload::Route(payload) => {
            assert_eq!(payload.excluded_reason.as_deref(), Some("removed_since"))
        }
        other => panic!("expected route payload, got {other:?}"),
    }
    // Retired work cannot reach the assembled spec...
    assert!(
        store
            .get_verified_fragment("route:GET /api/runs")
            .expect("get")
            .is_none()
    );
    // ...and the retirement is audited in the append-only drops trail.
    let drops = store
        .list_drops_for_task("route:GET /api/runs")
        .expect("drops");
    assert!(!drops.is_empty());
    assert!(drops.iter().all(|drop| drop.drop_reason == "removed_since"));
    // The retired operation is gone from the assembled spec.
    let assembled = app.assemble(false).expect("assemble");
    assert!(!assembled.yaml.contains("/api/runs"), "{}", assembled.yaml);
    drop(app);
    // Retirement audit rows are not citation-gate drops: the drop rate stays
    // clean and the reason is reported through task coverage.
    let report = nasca_json(&["report", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(report["drop_rate"]["dropped"], 0, "{report}");
    assert!(
        report["drop_rate"]["by_drop_reason"]
            .get("removed_since")
            .is_none(),
        "{report}"
    );
    assert_eq!(
        report["route_coverage"]["excluded_reasons"]["removed_since"],
        1
    );
}

#[test]
fn issue105_renamed_schema_retires_old_name() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    let submitted = submit_schema(&repo, AXUM_SOURCE);
    assert_eq!(submitted["task_status"], "done", "{submitted}");
    let renamed = AXUM_SOURCE.replace("RunSummary", "RunView");
    fs::write(repo.join("src/server.rs"), &renamed).expect("write change");
    let summary = refresh(&repo, &[]);
    assert!(
        strings(&summary, "removed_schemas").contains(&"RunSummary".to_owned()),
        "{summary}"
    );
    assert!(
        strings(&summary, "new_schemas").contains(&"RunView".to_owned()),
        "{summary}"
    );
    let app = App::open(&repo).expect("open");
    let store = app.store().expect("store");
    let old = store
        .get_task("schema:RunSummary")
        .expect("get")
        .expect("row");
    assert_eq!(old.status.as_str(), "excluded");
    // The verified fragment is gone and its elements are audited in drops.
    assert!(
        store
            .get_verified_fragment("schema:RunSummary")
            .expect("get")
            .is_none()
    );
    let drops = store
        .list_drops_for_task("schema:RunSummary")
        .expect("drops");
    assert!(!drops.is_empty());
    assert!(drops.iter().all(|drop| drop.drop_reason == "removed_since"));
    let new = store.get_task("schema:RunView").expect("get").expect("row");
    assert_eq!(new.status.as_str(), "pending");
}

#[test]
fn issue105_new_route_is_enqueued() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    // An untracked new source file is part of the change set and its route is
    // enqueued.
    fs::write(
        repo.join("src/extra.rs"),
        r#"use axum::{Router, routing::get};

pub fn extra() -> Router {
    Router::new().route("/api/extra", get(extra_handler))
}

async fn extra_handler() -> &'static str {
    "extra"
}
"#,
    )
    .expect("write untracked source");
    let summary = refresh(&repo, &[]);
    assert!(
        strings(&summary, "changed_files").contains(&"src/extra.rs".to_owned()),
        "{summary}"
    );
    assert!(
        strings(&summary, "new_routes").contains(&"GET /api/extra".to_owned()),
        "{summary}"
    );
    assert!(
        strings(&summary, "tasks_enqueued").contains(&"route:GET /api/extra".to_owned()),
        "{summary}"
    );
    let app = App::open(&repo).expect("open");
    let task = app
        .store()
        .expect("store")
        .get_task("route:GET /api/extra")
        .expect("get")
        .expect("row");
    assert_eq!(task.status.as_str(), "pending");
}

#[test]
fn issue105_unreachable_schema_stays_parked() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let source = format!(
        "{AXUM_SOURCE}\n#[derive(Debug, Serialize)]\npub struct Unused {{\n    pub extra: String,\n}}\n"
    );
    let (_dir, repo, _sha) = init_repo(&source);
    let summary = refresh(&repo, &[]);
    // A parked schema is discovered-but-unreachable, not removed.
    assert!(
        !strings(&summary, "removed_schemas").contains(&"Unused".to_owned()),
        "{summary}"
    );
    let app = App::open(&repo).expect("open");
    let task = app
        .store()
        .expect("store")
        .get_task("schema:Unused")
        .expect("get")
        .expect("row");
    assert_eq!(task.status.as_str(), "excluded");
    match TaskPayload::from_json(task.payload_json.as_deref().expect("payload")).expect("parse") {
        TaskPayload::Schema(payload) => {
            assert_eq!(
                payload.excluded_reason.as_deref(),
                Some("unreachable_schema")
            );
        }
        other => panic!("expected schema payload, got {other:?}"),
    }
}

#[test]
fn issue105_claimed_task_is_untouched() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, sha) = init_repo(AXUM_SOURCE);
    // Lease the route task before the source changes.
    let claim_id = claim(&repo, "route");
    let before = App::open(&repo)
        .expect("open")
        .store()
        .expect("store")
        .get_task("route:GET /api/runs")
        .expect("get")
        .expect("route row")
        .payload_json
        .expect("payload");
    let renamed = AXUM_SOURCE.replace("RunSummary", "RunView");
    fs::write(repo.join("src/server.rs"), &renamed).expect("write change");
    let summary = refresh(&repo, &[]);
    assert!(
        strings(&summary, "tasks_skipped_claimed").contains(&"route:GET /api/runs".to_owned()),
        "{summary}"
    );
    let app = App::open(&repo).expect("open");
    let task = app
        .store()
        .expect("store")
        .get_task("route:GET /api/runs")
        .expect("get")
        .expect("row");
    assert_eq!(task.status.as_str(), "claimed");
    assert_eq!(task.claim_id.as_deref(), Some(claim_id.as_str()));
    // The payload is not rewritten under the lease either.
    assert_eq!(task.payload_json.as_deref(), Some(before.as_str()));
    // The separate requeue row is still enqueued: it does not touch the lease,
    // so the fan-out signal is not lost while the agent is mid-draft.
    let requeue = app
        .store()
        .expect("store")
        .get_task("requeue:GET /api/runs")
        .expect("get")
        .expect("requeue row");
    assert_eq!(requeue.status.as_str(), "pending");
    drop(app);

    // Re-pinning is deferred while a task is under an active lease, so the
    // skipped change cannot be made permanent.
    let head = commit(&repo, "rename");
    assert_ne!(head, sha);
    let deferred = refresh(&repo, &["--repin"]);
    assert_eq!(deferred["repinned"], false, "{deferred}");
    assert!(
        strings(&deferred, "tasks_skipped_claimed").contains(&"route:GET /api/runs".to_owned()),
        "{deferred}"
    );
    assert_eq!(pinned(&repo), sha);
}

#[test]
fn issue105_shared_dto_change_fans_out_to_dependent_routes() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let two_routes = AXUM_SOURCE.replace(
        "        .route(\"/api/runs\", get(get_runs))\n",
        "        .route(\"/api/runs\", get(get_runs))\n        .route(\"/api/runs/current\", get(get_current))\n",
    ) + "\nasync fn get_current() -> Json<RunSummary> {\n    Json(RunSummary { id: \"now\".to_owned() })\n}\n";
    let (_dir, repo, _sha) = init_repo(&two_routes);
    // Verified routes are the ones that need agent review after a DTO change;
    // never-drafted pending routes are refreshed by re-discovery instead.
    let claim_id = claim_batch(&repo, "route", 2);
    for (path, handler, needle) in [
        ("/api/runs", "get_runs", "Json(RunSummary { id: \"run\""),
        (
            "/api/runs/current",
            "get_current",
            "Json(RunSummary { id: \"now\"",
        ),
    ] {
        let submitted = submit_fragment(
            &repo,
            &claim_id,
            &route_fragment(&two_routes, path, handler, needle),
        );
        assert_eq!(submitted["task_status"], "done", "{submitted}");
    }
    // Change the shared DTO only (add a field).
    let changed = two_routes.replace(
        "pub struct RunSummary {\n    pub id: String,\n}",
        "pub struct RunSummary {\n    pub id: String,\n    pub seed: u64,\n}",
    );
    assert_ne!(changed, two_routes);
    fs::write(repo.join("src/server.rs"), &changed).expect("write change");
    let summary = refresh(&repo, &[]);
    let requeued = strings(&summary, "tasks_requeued");
    assert!(
        requeued.contains(&"requeue:GET /api/runs".to_owned()),
        "{summary}"
    );
    assert!(
        requeued.contains(&"requeue:GET /api/runs/current".to_owned()),
        "{summary}"
    );
    assert_eq!(
        requeue_reason(&repo, "requeue:GET /api/runs"),
        "dependency_changed"
    );
}

/// MEDIUM 1 repro: `discover` between the source change and `refresh` refreshes
/// the schema task shape, so fan-out must also be seeded from stale citations.
#[test]
fn issue105_stale_schema_still_fans_out_after_discover() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    let submitted = submit_schema(&repo, AXUM_SOURCE);
    assert_eq!(submitted["task_status"], "done", "{submitted}");
    let route = submit_route(
        &repo,
        AXUM_SOURCE,
        "/api/runs",
        "get_runs",
        "Json(RunSummary { id: \"run\"",
    );
    assert_eq!(route["task_status"], "done", "{route}");

    // The schema citation goes stale, but re-discovery refreshes the task
    // payload first, so the shape comparison alone sees no change.
    let changed = AXUM_SOURCE.replace("pub id: String,", "pub id: u64,");
    fs::write(repo.join("src/server.rs"), &changed).expect("write change");
    nasca_json(&["discover", "--repo", repo_str(&repo), "--json"]);

    let summary = refresh(&repo, &[]);
    assert!(
        summary["invalidated_citations"].as_u64().unwrap_or(0) > 0,
        "{summary}"
    );
    assert!(
        strings(&summary, "tasks_requeued").contains(&"requeue:GET /api/runs".to_owned()),
        "{summary}"
    );
    // Since issue #103 the route also declares the changed RunSummary field
    // span as a dependency, so its own evidence is stale with the direct
    // reason `dependencyStale`; the fan-out signal is the requeue itself.
    assert_eq!(
        requeue_reason(&repo, "requeue:GET /api/runs"),
        "dependencyStale"
    );
}

#[test]
fn issue105_shape_change_requeues_with_source_changed() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    let submitted = submit_schema(&repo, AXUM_SOURCE);
    assert_eq!(submitted["task_status"], "done", "{submitted}");
    // Add a property after the cited ones: existing citations stay valid but
    // the discovered shape differs from the stored task payload.
    let changed = AXUM_SOURCE.replace(
        "pub struct RunSummary {\n    pub id: String,\n}",
        "pub struct RunSummary {\n    pub id: String,\n    pub seed: u64,\n}",
    );
    assert_ne!(changed, AXUM_SOURCE);
    fs::write(repo.join("src/server.rs"), &changed).expect("write change");
    let summary = refresh(&repo, &[]);
    assert_eq!(summary["invalidated_citations"], 0, "{summary}");
    assert_eq!(
        requeue_reason(&repo, "requeue:RunSummary"),
        "source_changed"
    );
}

#[test]
fn issue105_changed_mount_prefix_requeues_route() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_express_repo("/v1");
    let source = fs::read_to_string(repo.join("src/app.js")).expect("read app");
    let moved = source.replace("app.use('/v1'", "app.use('/v2'");
    assert_ne!(moved, source);
    fs::write(repo.join("src/app.js"), moved).expect("write change");
    let summary = refresh(&repo, &[]);
    assert!(
        strings(&summary, "removed_routes").contains(&"GET /v1/items".to_owned()),
        "{summary}"
    );
    assert!(
        strings(&summary, "new_routes").contains(&"GET /v2/items".to_owned()),
        "{summary}"
    );
}

fn init_express_repo(prefix: &str) -> (tempfile::TempDir, PathBuf, String) {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().to_path_buf();
    fs::write(
        repo.join("package.json"),
        r#"{"name":"fixture","dependencies":{"express":"^4"}}"#,
    )
    .expect("write package");
    fs::create_dir_all(repo.join("src")).expect("mkdir src");
    let source = format!(
        r#"const express = require('express');
const app = express();
const router = express.Router();
router.get('/items', (req, res) => res.json({{}}));
app.use('{prefix}', router);
app.listen(3000);
"#
    );
    fs::write(repo.join("src/app.js"), source).expect("write source");
    git(&repo, &["init", "-q"]);
    let sha = commit(&repo, "initial");
    let init = nasca_json(&["init", repo_str(&repo), "--json"]);
    assert_eq!(init["git_commit"], sha);
    nasca_json(&["discover", "--repo", repo_str(&repo), "--json"]);
    (dir, repo, sha)
}
