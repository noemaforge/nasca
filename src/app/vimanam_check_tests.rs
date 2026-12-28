use super::*;

use crate::io::vimanam::{
    FINDING_MISSING_OPERATION_DESCRIPTION, FINDING_UNUSED_COMPONENT_SCHEMA, VimanamError,
    VimanamOptions,
};
#[cfg(unix)]
use std::fs;
use tempfile::tempdir;

const STUB_SURFACE: &str = r##"{
      "schema_version": 2,
      "generator": { "name": "vimanam", "version": "2.7.0" },
      "file_sha256": "stub-sha-256",
      "contract": {
        "format": "openapi",
        "title": "Stub",
        "version": "1.0.0",
        "entities": [
          {
            "id": "op",
            "kind": "operation",
            "name": "/api/runs",
            "parent": null,
            "services": [],
            "native": { "format": "openapi", "method": "GET", "path": "/api/runs" },
            "attributes": { "summary": null, "description": "  " },
            "references": []
          },
          {
            "id": "r201",
            "kind": "result",
            "name": "201",
            "parent": "op",
            "services": [],
            "native": { "format": "openapi", "method": "GET", "path": "/api/runs", "status": "201" },
            "attributes": null,
            "references": []
          },
          {
            "id": "r404",
            "kind": "result",
            "name": "404",
            "parent": "op",
            "services": [],
            "native": { "format": "openapi", "method": "GET", "path": "/api/runs", "status": "404" },
            "attributes": { "$ref": "#/components/schemas/Missing" },
            "references": ["missing_entity_id"]
          },
          {
            "id": "type_unused",
            "kind": "type",
            "name": "Unused",
            "parent": null,
            "services": [],
            "native": { "format": "openapi", "pointer": "/types/Unused" },
            "attributes": { "type": "object" },
            "references": []
          },
          {
            "id": "type_other",
            "kind": "type",
            "name": "UnusedOther",
            "parent": null,
            "services": [],
            "native": { "format": "openapi", "pointer": "/types/UnusedOther" },
            "attributes": { "type": "object" },
            "references": []
          }
        ]
      }
    }"##;

#[cfg(unix)]
fn write_stub(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write stub");
    let mut permissions = fs::metadata(&path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("chmod stub");
    path
}

#[cfg(unix)]
fn success_stub(dir: &Path) -> PathBuf {
    let body = format!(
        r#"if [ "$1" = "--version" ]; then
  echo "vimanam 2.7.0"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  echo "Usage: vimanam surface <FILE>"
  exit 0
fi
if [ "$1" = "surface" ]; then
  cat <<'JSON'
{STUB_SURFACE}
JSON
  exit 0
fi
exit 2"#
    );
    write_stub(dir, "vimanam-success", &body)
}

#[cfg(unix)]
fn seed_canonical_schema(app: &mut App, name: &str) {
    let citation = Citation {
        file: "src/domain.rs".to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: "pub struct Unused {}".to_owned(),
    };
    let payload = SchemaTaskPayload {
        task_id: format!("schema:{name}"),
        schema_name: name.to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        discovery_source: DiscoverySource::AdapterStatic,
        source_spans: TaskSourceSpans::for_schema(citation, BTreeMap::new()),
        schema_index: Vec::new(),
        excluded_reason: None,
    };
    let mut task = Task::pending(format!("schema:{name}"), TaskKind::Schema, name);
    task.discovery_source = Some("adapter_static".to_owned());
    task.payload_json = Some(TaskPayload::Schema(payload).to_json().expect("payload"));
    app.store_mut()
        .expect("store")
        .enqueue_task(&task)
        .expect("enqueue canonical schema task");
}

#[cfg(unix)]
#[test]
fn check_success_assembles_on_demand_derives_findings_and_enqueues_grouped_requeues() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    let stub = success_stub(repo);
    let mut app = App::init(repo).expect("init");
    seed_canonical_schema(&mut app, "Unused");
    seed_canonical_schema(&mut app, "UnusedOther");
    assert!(!repo.join(OPENAPI_FILENAME).exists());

    let options = VimanamOptions::default().with_binary(&stub);
    let result = app.check(&options).expect("check succeeds");

    assert!(repo.join(OPENAPI_FILENAME).is_file());
    assert!(repo.join(EVIDENCE_FILENAME).is_file());
    assert_eq!(result.status, CheckStatus::Ready);
    assert_eq!(result.version.as_deref(), Some("2.7.0"));
    assert_eq!(
        result.spec_path,
        fs::canonicalize(repo).unwrap().join(OPENAPI_FILENAME)
    );
    assert_eq!(result.file_sha256.as_deref(), Some("stub-sha-256"));
    // The stub surface's `/api/runs` operation has no stored route task,
    // so its findings are skipped rather than requeued unanswerably; only
    // the two schema findings enqueue requeues.
    assert_eq!(result.requeues_enqueued, 2);

    let kinds: Vec<&str> = result.findings.iter().map(|f| f.kind.as_str()).collect();
    assert_eq!(
        kinds,
        vec![
            FINDING_UNUSED_COMPONENT_SCHEMA,
            FINDING_UNUSED_COMPONENT_SCHEMA,
        ]
    );
    assert_eq!(result.findings[0].task_id, "schema:Unused");
    assert_eq!(result.findings[1].task_id, "schema:UnusedOther");

    let store = app.store().expect("store");
    let tasks = store
        .list_tasks(Some(TaskKind::Requeue), None)
        .expect("requeues");
    assert_eq!(tasks.len(), 2);
    // No route requeue was written for the unmapped surface operation.
    assert!(
        store
            .get_task("requeue:GET /api/runs")
            .expect("get")
            .is_none()
    );

    let schema_task = store
        .get_task("requeue:Unused")
        .expect("get")
        .expect("schema requeue");
    assert_eq!(schema_task.target_key, "Unused");
    assert_eq!(
        schema_task.discovery_source.as_deref(),
        Some("adapter_static")
    );
    let schema_payload = match TaskPayload::from_json(schema_task.payload_json.as_deref().unwrap())
        .expect("parse payload")
    {
        TaskPayload::Requeue(payload) => payload,
        other => panic!("expected requeue payload, got {other:?}"),
    };
    assert_eq!(schema_payload.reason, FINDING_UNUSED_COMPONENT_SCHEMA);
    assert_eq!(
        schema_payload.hygiene_finding.as_deref(),
        Some(FINDING_UNUSED_COMPONENT_SCHEMA)
    );
    assert_eq!(
        schema_payload.canonical_task_id.as_deref(),
        Some("schema:Unused")
    );
    assert_eq!(schema_payload.canonical_kind.as_deref(), Some("schema"));
    assert_eq!(
        schema_payload.source_kind,
        Some(SourceKind::DeterministicStatic)
    );
    assert_eq!(
        schema_payload.pointer.as_deref(),
        Some(schema_pointer("Unused").as_str())
    );
    assert_eq!(schema_payload.element_kind.as_deref(), Some("requestField"));
    assert!(schema_payload.source_spans.declaration_span.is_some());
    assert!(schema_task.payload_json.is_some());

    // Report counts reflect the enqueued hygiene requeues.
    let report = app.report().expect("report");
    assert_eq!(report.hygiene.requeue_tasks, 2);
    assert_eq!(report.hygiene.pending, 2);
    assert_eq!(report.hygiene.hygiene_findings, 2);
    assert_eq!(
        report
            .hygiene
            .by_hygiene_finding
            .get(FINDING_MISSING_OPERATION_DESCRIPTION),
        None
    );
    assert_eq!(
        report
            .hygiene
            .by_hygiene_finding
            .get(FINDING_UNUSED_COMPONENT_SCHEMA),
        Some(&2)
    );
}

#[cfg(unix)]
#[test]
fn check_rerun_reopens_terminal_requeues_and_preserves_claimed_leases() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    let stub = success_stub(repo);
    let mut app = App::init(repo).expect("init");
    seed_canonical_schema(&mut app, "Unused");
    seed_canonical_schema(&mut app, "UnusedOther");
    let options = VimanamOptions::default().with_binary(&stub);
    let first = app.check(&options).expect("first check");
    // The stub surface's route findings have no stored route task and are
    // skipped; the two schema findings enqueue requeues.
    assert_eq!(first.requeues_enqueued, 2);

    let batch = app
        .store_mut()
        .expect("store")
        .claim_batch_at(Some(TaskKind::Requeue), 2, 300, 1_000)
        .expect("claim all requeues");
    assert_eq!(batch.tasks.len(), 2);
    let claim_id = batch.claim_id.clone();
    let store = app.store_mut().expect("store");
    assert!(
        store
            .mark_done_for_claim("requeue:Unused", &claim_id)
            .expect("mark Unused done")
    );
    assert!(
        store
            .mark_excluded_for_claim("requeue:UnusedOther", &claim_id)
            .expect("mark UnusedOther excluded")
    );

    let second = app.check(&options).expect("second check");
    assert_eq!(second.requeues_enqueued, 2);
    let store = app.store().expect("store");
    for task_id in ["requeue:Unused", "requeue:UnusedOther"] {
        let reopened = store
            .get_task(task_id)
            .expect("get")
            .unwrap_or_else(|| panic!("missing {task_id}"));
        assert_eq!(reopened.status, TaskStatus::Pending);
        assert_eq!(reopened.claim_id, None);
        assert_eq!(reopened.claimed_at, None);
    }

    // A claimed (non-terminal) requeue keeps its status and lease.
    let claimed_batch = app
        .store_mut()
        .expect("store")
        .claim_batch_at(Some(TaskKind::Requeue), 1, 300, 2_000)
        .expect("claim one requeue");
    assert_eq!(claimed_batch.tasks.len(), 1);
    let claimed_task_id = claimed_batch.tasks[0].id.clone();
    let claimed_claim_id = claimed_batch.claim_id.clone();
    let third = app.check(&options).expect("third check");
    assert_eq!(third.requeues_enqueued, 2);
    let claimed = app
        .store()
        .expect("store")
        .get_task(&claimed_task_id)
        .expect("get")
        .unwrap_or_else(|| panic!("missing {claimed_task_id}"));
    assert_eq!(claimed.status, TaskStatus::Claimed);
    assert_eq!(claimed.claim_id.as_deref(), Some(claimed_claim_id.as_str()));
    assert!(claimed.claimed_at.is_some());
}

#[test]
fn check_degrades_cleanly_when_vimanam_is_missing_or_too_old() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    let app = App::init(repo).expect("init");
    let missing = VimanamOptions::default().with_binary(repo.join("no-such-vimanam"));
    let degraded = app.check(&missing).expect("missing binary is not an error");
    assert!(matches!(degraded.status, CheckStatus::Degraded { .. }));
    if let CheckStatus::Degraded { reason } = &degraded.status {
        assert!(reason.contains("not found"), "{reason}");
    }
    assert_eq!(degraded.version, None);
    assert!(degraded.findings.is_empty());
    assert_eq!(degraded.requeues_enqueued, 0);
    assert_eq!(degraded.file_sha256, None);
    assert_eq!(
        app.store()
            .expect("store")
            .list_tasks(Some(TaskKind::Requeue), None)
            .expect("requeues")
            .len(),
        0
    );

    #[cfg(unix)]
    {
        let old_stub = write_stub(
            repo,
            "vimanam-old",
            r#"if [ "$1" = "--version" ]; then
  echo "vimanam 1.7.0"
  exit 0
fi
if [ "$1" = "surface" ]; then
  echo "usage: vimanam [OPTIONS] <FILE>"
  echo "commands: diff help"
  exit 0
fi
exit 2"#,
        );
        let old = app
            .check(&VimanamOptions::default().with_binary(old_stub))
            .expect("old vimanam degrades");
        // 1.7.0 has no working surface subcommand: detect returns TooOld and
        // the app degrades cleanly with the version recorded.
        match old.status {
            CheckStatus::Degraded { reason } => {
                assert!(reason.contains("surface"), "{reason}");
                assert!(reason.contains("1.7.0"), "{reason}");
            }
            other => panic!("expected degraded, got {other:?}"),
        }
        assert_eq!(old.version.as_deref(), Some("1.7.0"));
        assert!(old.findings.is_empty());
        assert_eq!(old.requeues_enqueued, 0);
    }
}

#[cfg(unix)]
#[test]
fn check_surface_failure_returns_structured_check_error() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    let stub = write_stub(
        repo,
        "vimanam-failing",
        r#"if [ "$1" = "--version" ]; then
  echo "vimanam 2.7.0"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  exit 0
fi
if [ "$1" = "surface" ]; then
  echo "surface exploded" >&2
  exit 3
fi
exit 2"#,
    );
    let app = App::init(repo).expect("init");
    let err = app
        .check(&VimanamOptions::default().with_binary(stub))
        .expect_err("nonzero surface exit is an error");
    match err {
        AppError::Check(VimanamError::ExitStatus {
            operation,
            code,
            stderr_excerpt,
        }) => {
            assert_eq!(operation, "surface");
            assert_eq!(code, Some(3));
            assert!(
                stderr_excerpt.contains("surface exploded"),
                "{stderr_excerpt}"
            );
        }
        other => panic!("expected VimanamError::ExitStatus, got {other:?}"),
    }
    assert!(
        app.store()
            .expect("store")
            .list_tasks(Some(TaskKind::Requeue), None)
            .expect("requeues")
            .is_empty()
    );
}

#[test]
fn check_explicit_missing_spec_is_an_error() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    let app = App::init(repo).expect("init");
    let options = VimanamOptions::default()
        .with_binary(repo.join("missing-vimanam"))
        .with_spec("missing-spec.yaml");
    let err = app.check(&options).expect_err("missing explicit spec");
    assert!(matches!(err, AppError::Io(_)), "{err:?}");
    assert!(!repo.join("missing-spec.yaml").exists());
}

#[cfg(not(unix))]
#[test]
fn check_stub_tests_skip_on_non_unix() {
    // Shell-script stubs require Unix; the pure derivation tests in
    // io::vimanam and the missing-binary degradation test above still run.
}
