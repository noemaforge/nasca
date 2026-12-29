use super::*;
use crate::app::{KeptElementRecord, Rate, Report};
use crate::completeness::CompletenessReport;
use crate::core::discovery::{Method, Transport};
use crate::io::probe_runner::{ProbeRunSummary, StepSummary};
use crate::io::store::{ProbeRun, TaskStatus};
use serde_json::json;

fn citation(file: &str) -> Citation {
    Citation {
        file: file.to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: "snippet".to_owned(),
    }
}

fn task(id: &str, kind: TaskKind, status: TaskStatus) -> Task {
    let mut task = Task::pending(id, kind, id.split_once(':').map_or(id, |(_, rest)| rest));
    task.status = status;
    task
}

fn fragment(task_id: &str, evidence: FragmentEvidence, draft: DraftFragment) -> VerifiedFragment {
    VerifiedFragment {
        task_id: task_id.to_owned(),
        kind: "route".to_owned(),
        target_key: String::new(),
        fragment_json: serde_json::to_string(&draft).expect("draft json"),
        evidence_json: serde_json::to_string(&evidence).expect("evidence json"),
        kept_element_count: evidence.kept.len(),
        updated_at: "2026-01-01T00:00:00Z".to_owned(),
        verified_commit: String::new(),
        nasca_version: "test".to_owned(),
        verified_at: "2026-01-01T00:00:00Z".to_owned(),
    }
}

fn empty_report() -> Report {
    Report {
        schema_coverage: crate::app::SchemaCoverage::default(),
        route_coverage: crate::app::RouteCoverage {
            total: 0,
            done: 0,
            pending: 0,
            claimed: 0,
            excluded: 0,
            unaccounted: 0,
            excluded_reasons: BTreeMap::new(),
        },
        drop_rate: crate::app::DropRate {
            dropped: 0,
            kept: 0,
            proposed: 0,
            rate: Rate::from_counts(0, 0),
            by_element_kind: BTreeMap::new(),
            by_drop_reason: BTreeMap::new(),
        },
        evidence_mix: crate::app::EvidenceMix {
            total: 0,
            static_count: 0,
            cited: 0,
            inferred: 0,
            observed: 0,
        },
        dependencies: crate::app::DependencyStats::default(),
        hygiene: crate::app::HygieneStats {
            requeue_tasks: 0,
            pending: 0,
            claimed: 0,
            done: 0,
            excluded: 0,
            by_reason: BTreeMap::new(),
            hygiene_findings: 0,
            by_hygiene_finding: BTreeMap::new(),
        },
        type_mismatches: crate::type_mismatch::TypeMismatchReport::default(),
        semantic_findings: crate::semantic_checks::SemanticFindingReport::default(),
        completeness: CompletenessReport::default(),
        probes: crate::app::ProbeStats {
            runs: 0,
            finished: 0,
            unfinished: 0,
            entries: Vec::new(),
        },
    }
}

fn route_draft() -> DraftFragment {
    let mut responses = BTreeMap::new();
    responses.insert(
        "200".to_owned(),
        crate::core::fragment::ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: Some("Thing".to_owned()),
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: citation("src/server.rs"),
            description: None,
            sse: None,
        },
    );
    DraftFragment::Route(Box::new(RouteFragment {
        task_id: "route:GET /things".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/things".to_owned(),
        transport: Transport::Http,
        operation_citation: citation("src/server.rs"),
        handler_citation: citation("src/server.rs"),
        summary: None,
        description: Some("Things <script>alert(1)</script>".to_owned()),
        security: None,
        security_alternatives: Vec::new(),
        parameters: Vec::new(),
        request_body: None,
        responses,
    }))
}

#[test]
fn grade_families_cover_every_spelling() {
    assert_eq!(grade_family("static"), "static");
    assert_eq!(grade_family("cited"), "cited");
    assert_eq!(grade_family("inferred"), "inferred");
    assert_eq!(grade_family("observed"), "unknown");
    assert_eq!(grade_family("observed:3"), "observed");
    assert_eq!(grade_family("mystery"), "unknown");
}

#[test]
fn build_records_kept_and_dropped_rows_refs_and_descriptions() {
    let route_task = task("route:GET /things", TaskKind::Route, TaskStatus::Done);
    let evidence = FragmentEvidence {
        task_id: route_task.id.clone(),
        kind: "route".to_owned(),
        target_key: "GET /things".to_owned(),
        kept: vec![KeptElementRecord {
            pointer: "/paths/GET ~1things/responses/200".to_owned(),
            element_kind: "statusCode".to_owned(),
            evidence: "cited".to_owned(),
            citation: Some(citation("src/server.rs")),
            gate_verified: true,
            depends_on: Vec::new(),
            dependency_status: None,
        }],
    };
    let draft = route_draft();
    let fragments = vec![fragment(&route_task.id, evidence, draft)];
    let drops = vec![DropRecord::new(
        "route:GET /things",
        "responseField",
        "/paths/GET ~1things/responses/200/properties/ghost",
        "anchorMismatch",
        serde_json::to_string(&Some(citation("src/<script>alert(1)</script>.rs")))
            .expect("citation json"),
        "2026-01-01T00:00:00Z",
    )];
    let data = build(
        &empty_report(),
        &[route_task],
        &drops,
        &fragments,
        &[] as &[ProbeRun],
        None,
    );
    assert_eq!(data.rows.len(), 2);
    assert_eq!(data.rows[0].source, "kept");
    assert_eq!(data.rows[0].grade_family, "cited");
    assert_eq!(data.rows[0].status, "done");
    assert_eq!(data.rows[0].snippet.as_deref(), Some("snippet"));
    assert_eq!(data.rows[0].verification.as_deref(), Some("unknown"));
    assert_eq!(data.rows[1].source, "dropped");
    assert_eq!(data.rows[1].grade_family, "dropped");
    assert_eq!(
        data.refs,
        vec![RefEdge {
            from: "/paths/GET ~1things/responses/200".to_owned(),
            to: "/components/schemas/Thing".to_owned(),
            label: "response 200".to_owned(),
        }]
    );
    assert!(
        data.descriptions
            .values()
            .any(|text| text.contains("<script>alert(1)</script>")),
        "{:?}",
        data.descriptions
    );
    assert_eq!(data.facets.grades.get("cited"), Some(&1));
    assert_eq!(data.facets.grades.get("dropped"), Some(&1));
    assert_eq!(data.tasks.len(), 1);
    assert_eq!(data.tasks[0].kept, 1);
    assert_eq!(data.tasks[0].dropped, 1);
    assert!(data.requeues.is_empty());
}

fn step(name: &str, method: &str, path: &str, matched: bool) -> StepSummary {
    StepSummary {
        name: name.to_owned(),
        method: method.to_owned(),
        path_template: path.to_owned(),
        status: Some(200),
        status_matched: matched,
        expected_status: vec![200],
        unauthenticated_status: None,
        saved_variables: Vec::new(),
        response_json_present: true,
        response_content_type: Some("application/json".to_owned()),
        error: None,
        negative: None,
    }
}

#[test]
fn route_identities_follow_explain_rules() {
    let route_task = task("route:GET /things", TaskKind::Route, TaskStatus::Done);
    let mut fallback_task = task("route:GET /*", TaskKind::Route, TaskStatus::Done);
    fallback_task.transport = Some("static_fallback".to_owned());
    let schema_task = task("schema:Thing", TaskKind::Schema, TaskStatus::Done);
    let mut payload = RequeuePayload::new("requeue:Thing", "Thing", "type-mismatch");
    payload.canonical_task_id = Some("schema:Thing".to_owned());
    let mut requeue_task = task("requeue:Thing", TaskKind::Requeue, TaskStatus::Pending);
    requeue_task.payload_json = Some(
        TaskPayload::Requeue(payload)
            .to_json()
            .expect("requeue payload"),
    );
    let tasks = [route_task, fallback_task, schema_task, requeue_task];
    let tasks_by_id: BTreeMap<&str, &Task> =
        tasks.iter().map(|task| (task.id.as_str(), task)).collect();
    let evidence = FragmentEvidence {
        task_id: "route:GET /things".to_owned(),
        kind: "route".to_owned(),
        target_key: "GET /things".to_owned(),
        kept: Vec::new(),
    };
    let fragments = vec![fragment("route:GET /things", evidence, route_draft())];
    let schema_routes = schema_route_identities(&fragments);
    let route = vec![("GET".to_owned(), "/things".to_owned())];
    assert_eq!(
        route_identities("route:GET /things", &tasks_by_id, &schema_routes, 0),
        route
    );
    assert_eq!(
        route_identities("schema:Thing", &tasks_by_id, &schema_routes, 0),
        route
    );
    assert_eq!(
        route_identities("requeue:Thing", &tasks_by_id, &schema_routes, 0),
        route
    );
    // A static fallback is still a route identity, matching explain.
    assert_eq!(
        route_identities("route:GET /*", &tasks_by_id, &schema_routes, 0),
        vec![("GET".to_owned(), "/*".to_owned())]
    );
}

#[test]
fn probe_attribution_filters_unmatched_normalizes_and_sorts_steps() {
    let run = ProbeRun {
        id: Some(7),
        base_url: "http://127.0.0.1:9090".to_owned(),
        started_at: "2026-01-01T00:00:00Z".to_owned(),
        finished_at: Some("2026-01-01T00:00:01Z".to_owned()),
        summary_json: Some(
            serde_json::to_string(&ProbeRunSummary {
                base_url: "http://127.0.0.1:9090".to_owned(),
                auth_configured: false,
                steps: vec![
                    step("zeta", "GET", "/things/:id", true),
                    step("alpha", "get", "/things/{id}", true),
                    step("alpha", "GET", "/things/{id}", true),
                    step("skipped", "GET", "/things/{id}", false),
                    step("other", "GET", "/elsewhere", true),
                ],
                all_statuses_matched: false,
                has_errors: false,
            })
            .expect("summary json"),
        ),
    };
    let identities = vec![("GET".to_owned(), "/things/{id}".to_owned())];
    let runs = crate::explain::matching_probe_runs(&[run], &identities);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].steps, vec!["alpha".to_owned(), "zeta".to_owned()]);
}

#[test]
fn descriptions_are_keyed_at_the_description_element() {
    use crate::core::fragment::{SchemaFragment, SchemaType, SourceKind};
    let draft = DraftFragment::Schema(SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:Thing".to_owned(),
        name: "Thing".to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation: citation("src/models.rs"),
        description: Some("schema description".to_owned()),
        properties: BTreeMap::from([(
            "id".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: true,
                nullable: false,
                citation: citation("src/models.rs"),
                description: Some("field description".to_owned()),
                properties: BTreeMap::new(),
                items: None,
            },
        )]),
    });
    let evidence = FragmentEvidence {
        task_id: "schema:Thing".to_owned(),
        kind: "schema".to_owned(),
        target_key: "Thing".to_owned(),
        kept: Vec::new(),
    };
    let descriptions = collect_descriptions(&[fragment("schema:Thing", evidence, draft)]);
    assert_eq!(
        descriptions
            .get("/components/schemas/Thing/description")
            .map(String::as_str),
        Some("schema description")
    );
    assert_eq!(
        descriptions
            .get("/components/schemas/Thing/properties/id/description")
            .map(String::as_str),
        Some("field description")
    );
}

#[test]
fn requeues_carry_reason_and_chain() {
    let mut payload = RequeuePayload::new("requeue:Thing", "Thing", "type-mismatch");
    payload.canonical_task_id = Some("schema:Thing".to_owned());
    payload.pointer = Some("/components/schemas/Thing/properties/id".to_owned());
    let mut requeue = Task::pending("requeue:Thing", TaskKind::Requeue, "Thing");
    requeue.payload_json = Some(
        TaskPayload::Requeue(payload)
            .to_json()
            .expect("requeue payload"),
    );
    let requeues = collect_requeues(&[requeue]);
    assert_eq!(requeues.len(), 1);
    assert_eq!(requeues[0].reason, "type-mismatch");
    assert_eq!(
        requeues[0].chain,
        vec!["requeue:Thing".to_owned(), "schema:Thing".to_owned()]
    );
}

#[test]
fn empty_workspace_builds_empty_data() {
    let data = build(&empty_report(), &[], &[], &[], &[] as &[ProbeRun], None);
    assert!(data.rows.is_empty());
    assert!(data.refs.is_empty());
    assert!(data.tasks.is_empty());
    assert!(data.requeues.is_empty());
    assert!(data.descriptions.is_empty());
    assert_eq!(
        serde_json::to_value(&data).expect("json")["rows"],
        json!([])
    );
}
