use super::helpers::*;
use super::*;

#[test]
fn tools_unknowns_groups_rows_and_lists_parked_and_seed_unknown() {
    let (_dir, repo) = axum_repo();
    run_init(&repo, &InitArgs::default()).expect("init");
    run_discover(&repo, &DiscoverArgs::default()).expect("discover");

    // A parked schema, a requeue row for an unresolved mount (no real
    // adapter needed for the query shape), and a route whose seeds could
    // not be analyzed.
    {
        let mut app = App::open(&repo).expect("open");
        let store = app.store_mut().expect("store");
        let parked = crate::app::SchemaTaskPayload {
            task_id: "schema:Parked".to_owned(),
            schema_name: "Parked".to_owned(),
            source_kind: crate::core::fragment::SourceKind::DeterministicStatic,
            discovery_source: crate::core::discovery::DiscoverySource::AdapterStatic,
            source_spans: crate::app::TaskSourceSpans::default(),
            schema_index: Vec::new(),
            excluded_reason: Some("unreachable_schema".to_owned()),
        };
        let mut parked_task =
            crate::io::store::Task::pending("schema:Parked", TaskKind::Schema, "Parked");
        parked_task.status = crate::io::store::TaskStatus::Excluded;
        parked_task.payload_json = Some(
            crate::app::TaskPayload::Schema(parked)
                .to_json()
                .expect("parked payload json"),
        );
        store.enqueue_task(&parked_task).expect("enqueue parked");

        let target = "GET /products/<mounted-router-unresolved>";
        let payload = crate::app::RequeuePayload::new(
            format!("exclude:{target}"),
            target,
            "mounted_router_unresolved",
        );
        let mut task =
            crate::io::store::Task::pending(format!("exclude:{target}"), TaskKind::Requeue, target);
        task.payload_json = Some(
            crate::app::TaskPayload::Requeue(payload)
                .to_json()
                .expect("payload json"),
        );
        store
            .enqueue_requeue_task(&task)
            .expect("enqueue exclusion");

        let route = store
            .get_task("route:GET /api/runs")
            .expect("get route")
            .expect("route task");
        let mut payload = match crate::app::TaskPayload::from_json(
            route.payload_json.as_deref().expect("route payload"),
        )
        .expect("parse route payload")
        {
            crate::app::TaskPayload::Route(payload) => payload,
            other => panic!("expected route payload, got {:?}", other.kind()),
        };
        payload.schema_seed_unknown = Some(true);
        let mut updated = route.clone();
        updated.payload_json = Some(
            crate::app::TaskPayload::Route(payload)
                .to_json()
                .expect("route payload json"),
        );
        // Re-enqueue replaces the row (same id).
        store.enqueue_task(&updated).expect("update route payload");
    }

    let all = run_unknowns(&repo, &UnknownsArgs::default()).expect("unknowns");
    assert!(!all.rows.is_empty());
    assert!(
        all.rows
            .iter()
            .all(|row| row.status == CompletenessStatus::Unknown)
    );
    let operation_group = all
        .groups
        .iter()
        .find(|group| group.capability == "operation")
        .expect("operation group");
    assert_eq!(
        all.rows
            .iter()
            .filter(|row| row.capability == "operation")
            .count(),
        operation_group.count
    );
    assert_eq!(all.returned_rows, all.rows.len());
    assert!(
        all.parked_schemas
            .iter()
            .any(|schema| schema.schema == "Parked"
                && schema.reason.as_deref() == Some("unreachable_schema")),
        "{all:?}"
    );
    assert!(
        all.unresolved_mounts
            .iter()
            .any(|mount| mount.reason == "mounted_router_unresolved"),
        "{all:?}"
    );
    assert_eq!(
        all.seed_unknown_routes,
        vec!["route:GET /api/runs".to_owned()]
    );

    // Querying a requeue task id matches the row itself, not only rows
    // reached through its canonical target.
    let exclusion_target = "exclude:GET /products/<mounted-router-unresolved>";
    let requeue_impact = run_impact(
        &repo,
        &ImpactArgs {
            target: exclusion_target.to_owned(),
            line: None,
            limit: 20,
            offset: 0,
        },
    )
    .expect("requeue impact");
    assert!(
        requeue_impact
            .matched_tasks
            .iter()
            .any(|task| task.task_id == exclusion_target),
        "{requeue_impact:?}"
    );
    assert!(
        requeue_impact
            .requeues
            .iter()
            .any(|requeue| requeue.task_id == exclusion_target),
        "{requeue_impact:?}"
    );

    let operation = run_unknowns(
        &repo,
        &UnknownsArgs {
            capability: Some("operation".to_owned()),
            ..UnknownsArgs::default()
        },
    )
    .expect("capability filter");
    assert!(
        operation
            .rows
            .iter()
            .all(|row| row.capability == "operation"),
        "{operation:?}"
    );
    let route_subject = run_unknowns(
        &repo,
        &UnknownsArgs {
            subject: Some("route:GET".to_owned()),
            ..UnknownsArgs::default()
        },
    )
    .expect("subject filter");
    assert!(
        route_subject
            .rows
            .iter()
            .all(|row| row.subject.contains("route:GET")),
        "{route_subject:?}"
    );
    let one = run_unknowns(
        &repo,
        &UnknownsArgs {
            limit: 1,
            ..UnknownsArgs::default()
        },
    )
    .expect("limited");
    assert_eq!(one.rows.len(), 1);
    assert!(one.truncated);
    let second = run_unknowns(
        &repo,
        &UnknownsArgs {
            limit: 1,
            offset: 1,
            ..UnknownsArgs::default()
        },
    )
    .expect("second page");
    assert_eq!(second.offset, 1);
    assert_eq!(second.rows.len(), 1);
    assert_ne!(one.rows[0], second.rows[0]);
    let zero = run_unknowns(
        &repo,
        &UnknownsArgs {
            limit: 0,
            ..UnknownsArgs::default()
        },
    )
    .expect_err("zero limit");
    assert_eq!(zero.code, "invalid_arguments");
}

#[test]
fn tools_evidence_reuses_explain_and_bounds_sections() {
    let (_dir, repo) = axum_repo();
    seed_query_workspace(&repo);

    let route = run_evidence(
        &repo,
        &EvidenceArgs {
            target: "route:GET /api/runs".to_owned(),
            kind: None,
            limit: 20,
            offset: 0,
        },
    )
    .expect("route evidence");
    assert!(route.resolved);
    let task = route.task.as_ref().expect("task summary");
    assert_eq!(task.task_id, "route:GET /api/runs");
    assert_eq!(task.status, "done");
    assert!(!route.evidence.is_empty(), "{route:?}");
    for entry in &route.evidence {
        assert!(!entry.grade.is_empty());
        assert!(!entry.source_stage.is_empty());
        assert!(!entry.verification.is_empty());
        assert!(entry.pointer.starts_with("/paths/GET ~1api~1runs"));
    }
    assert_eq!(route.total_evidence, route.evidence.len());
    assert!(!route.truncated);

    let schema = run_evidence(
        &repo,
        &EvidenceArgs {
            target: "RunSummary".to_owned(),
            kind: None,
            limit: 20,
            offset: 0,
        },
    )
    .expect("schema evidence");
    assert!(schema.resolved);
    assert!(
        schema
            .evidence
            .iter()
            .any(|entry| entry.pointer == "/components/schemas/RunSummary")
    );

    let operation_only = run_evidence(
        &repo,
        &EvidenceArgs {
            target: "route:GET /api/runs".to_owned(),
            kind: Some("operation".to_owned()),
            limit: 20,
            offset: 0,
        },
    )
    .expect("kind filter");
    assert!(
        operation_only
            .evidence
            .iter()
            .all(|entry| entry.element_kind.as_deref() == Some("operation")),
        "{operation_only:?}"
    );

    let bounded = run_evidence(
        &repo,
        &EvidenceArgs {
            target: "route:GET /api/runs".to_owned(),
            kind: None,
            limit: 1,
            offset: 0,
        },
    )
    .expect("bounded");
    assert_eq!(bounded.evidence.len(), 1);
    assert!(bounded.truncated);
    let next_page = run_evidence(
        &repo,
        &EvidenceArgs {
            target: "route:GET /api/runs".to_owned(),
            kind: None,
            limit: 1,
            offset: 1,
        },
    )
    .expect("next evidence page");
    assert_eq!(next_page.evidence.len(), 1);
    assert_ne!(
        bounded.evidence[0].pointer, next_page.evidence[0].pointer,
        "offset must page the evidence section"
    );

    let missing = run_evidence(
        &repo,
        &EvidenceArgs {
            target: "no-such-target".to_owned(),
            kind: None,
            limit: 20,
            offset: 0,
        },
    )
    .expect("unresolved target is not an error");
    assert!(!missing.resolved);
    assert!(missing.evidence.is_empty());

    let invalid_kind = run_evidence(
        &repo,
        &EvidenceArgs {
            target: "route:GET /api/runs".to_owned(),
            kind: Some("not-a-kind".to_owned()),
            limit: 20,
            offset: 0,
        },
    )
    .expect_err("invalid kind");
    assert_eq!(invalid_kind.code, "invalid_arguments");
    let blank = run_evidence(
        &repo,
        &EvidenceArgs {
            target: "  ".to_owned(),
            kind: None,
            limit: 20,
            offset: 0,
        },
    )
    .expect_err("blank target");
    assert_eq!(blank.code, "invalid_arguments");
}

#[test]
fn tools_changes_reports_bounded_contract_diff() {
    if !mcp_git_available() {
        eprintln!("skipping MCP changes test: git is not available");
        return;
    }
    let spec_v1 = r#"openapi: "3.1.0"
info:
  title: Fixture
  version: "1.0.0"
paths:
  /api/runs:
    get:
      responses:
        "200":
          description: ok
          content:
            application/json:
              schema:
                type: object
                properties:
                  id:
                    type: string
"#;
    let spec_v2 = spec_v1.replace(
        "                  id:\n                    type: string\n",
        "                  id:\n                    type: integer\n",
    ) + r#"  /api/runs/{id}:
    get:
      parameters:
        - name: id
          in: path
          required: true
          schema:
            type: string
      responses:
        "200":
          description: ok
"#;
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", AXUM_SOURCE),
        ("openapi.yaml", spec_v1),
        ("evidence.json", "{\"elements\": {}}\n"),
    ]);
    mcp_git(&repo, &["init", "-q"]);
    let first = mcp_git_commit(&repo, "contract v1");
    run_init(&repo, &InitArgs::default()).expect("init");
    fs::write(repo.join("openapi.yaml"), &spec_v2).expect("write v2");
    let second = mcp_git_commit(&repo, "contract v2");

    let report = run_changes(
        &repo,
        &ChangesArgs {
            from: Some(first.clone()),
            to: Some(second.clone()),
            spec: Some("openapi.yaml".to_owned()),
            limit: 1,
            offset: 0,
        },
    )
    .expect("changes");
    assert_eq!(report.report.from.commit, first);
    assert_eq!(report.report.to.commit, second);
    assert_eq!(report.report.spec_path.as_deref(), Some("openapi.yaml"));
    assert!(report.total_changes >= 1, "{report:?}");
    assert_eq!(report.returned_changes, 1);
    assert_eq!(report.report.changes.len(), 1);
    assert_eq!(report.truncated, report.total_changes > 1);
    let summary_total = report.report.summary.breaking
        + report.report.summary.non_breaking
        + report.report.summary.review;
    assert_eq!(summary_total, report.total_changes);
    assert!(report.total_changes >= 2, "{report:?}");
    let second_page = run_changes(
        &repo,
        &ChangesArgs {
            from: Some(first.clone()),
            to: Some(second.clone()),
            spec: Some("openapi.yaml".to_owned()),
            limit: 1,
            offset: 1,
        },
    )
    .expect("second changes page");
    assert_eq!(second_page.offset, 1);
    assert_eq!(second_page.returned_changes, 1);
    assert_eq!(second_page.total_changes, report.total_changes);
    assert_ne!(
        second_page.report.changes[0].pointer, report.report.changes[0].pointer,
        "offset must page the change list"
    );

    // `from` defaults to the workspace pin (the first commit).
    let pinned = run_changes(
        &repo,
        &ChangesArgs {
            from: None,
            to: Some(second.clone()),
            spec: Some("openapi.yaml".to_owned()),
            limit: 50,
            offset: 0,
        },
    )
    .expect("pinned changes");
    assert_eq!(pinned.report.from.commit, first);

    let bad_ref = run_changes(
        &repo,
        &ChangesArgs {
            from: Some("no-such-ref".to_owned()),
            to: None,
            spec: Some("openapi.yaml".to_owned()),
            limit: 50,
            offset: 0,
        },
    )
    .expect_err("bad ref");
    assert_eq!(bad_ref.code, "invalid_git_ref");

    let escaping = run_changes(
        &repo,
        &ChangesArgs {
            from: Some(first.clone()),
            to: Some(second.clone()),
            spec: Some("../outside.yaml".to_owned()),
            limit: 50,
            offset: 0,
        },
    )
    .expect_err("escaping spec");
    assert_eq!(escaping.code, "invalid_arguments");

    let zero = run_changes(
        &repo,
        &ChangesArgs {
            from: Some(first),
            to: Some(second),
            spec: Some("openapi.yaml".to_owned()),
            limit: 0,
            offset: 0,
        },
    )
    .expect_err("zero limit");
    assert_eq!(zero.code, "invalid_arguments");
}
