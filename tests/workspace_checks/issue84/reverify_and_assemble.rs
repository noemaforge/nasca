//! End-to-end reproduction tests for issue #84: citation re-verification on
//! assemble, verification provenance, observed resets, and init drift.

use std::fs;

use serde_json::{Value, json};
use tempfile::tempdir;

use super::helpers::*;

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
