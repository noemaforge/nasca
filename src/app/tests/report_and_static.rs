use super::helpers::*;
use super::*;

#[test]
fn report_on_empty_workspace_is_all_zeros_and_deterministic() {
    let (_dir, repo) = axum_repo();
    let app = App::init(&repo).expect("init workspace");
    let report = app.report().expect("empty report");

    assert_eq!(report.route_coverage.total, 0);
    assert_eq!(report.route_coverage.done, 0);
    assert_eq!(report.route_coverage.pending, 0);
    assert_eq!(report.route_coverage.claimed, 0);
    assert_eq!(report.route_coverage.excluded, 0);
    assert!(report.route_coverage.excluded_reasons.is_empty());
    assert_eq!(report.drop_rate.dropped, 0);
    assert_eq!(report.drop_rate.kept, 0);
    assert_eq!(report.drop_rate.proposed, 0);
    assert_eq!(report.drop_rate.rate, Rate::from_counts(0, 0));
    assert_eq!(report.drop_rate.rate.basis_points, 0);
    assert!(report.drop_rate.by_element_kind.is_empty());
    assert!(report.drop_rate.by_drop_reason.is_empty());
    assert_eq!(report.evidence_mix.total, 0);
    assert_eq!(report.evidence_mix.static_count, 0);
    assert_eq!(report.evidence_mix.cited, 0);
    assert_eq!(report.evidence_mix.inferred, 0);
    assert_eq!(report.evidence_mix.observed, 0);
    assert_eq!(report.hygiene.requeue_tasks, 0);
    assert_eq!(report.hygiene.hygiene_findings, 0);
    assert_eq!(report.probes.runs, 0);
    assert_eq!(report.probes.finished, 0);
    assert_eq!(report.probes.unfinished, 0);
    assert!(report.probes.entries.is_empty());
    assert!(report.completeness.rows.is_empty());
    assert_eq!(report.completeness.totals, CompletenessTally::default());
    assert_eq!(report.completeness.by_status.values().sum::<usize>(), 0);

    let first = serde_json::to_string(&report).expect("serialize report");
    let second = serde_json::to_string(&app.report().expect("report again")).expect("serialize");
    assert_eq!(first, second);
    assert!(first.contains("\"basis_points\":0"));
}

const REPORT_SOURCE: &str = r#"use axum::{Router, routing::get, Json};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(get_runs))
        .route_service("/operator", ServeFile::new("operator.html"))
}

async fn get_runs() -> Json<RunSummary> {
    let summary = RunSummary { id: "run".to_owned() };
    Json(summary)
}
"#;

fn report_repo() -> (tempfile::TempDir, PathBuf) {
    write_repo(&[("Cargo.toml", AXUM_CARGO), ("src/server.rs", REPORT_SOURCE)])
}

#[test]
fn report_after_full_workflow_matches_expected_counts() {
    let (_dir, repo) = report_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");

    let initial = app.report().expect("report after discover");
    assert_eq!(initial.route_coverage.total, 2);
    assert_eq!(initial.route_coverage.pending, 1);
    assert_eq!(initial.route_coverage.done, 0);
    assert_eq!(initial.route_coverage.claimed, 0);
    assert_eq!(initial.route_coverage.excluded, 1);
    assert_eq!(
        initial.route_coverage.excluded_reasons.get("route_service"),
        Some(&1)
    );
    assert_eq!(initial.hygiene.requeue_tasks, 0);
    assert_eq!(initial.hygiene.excluded, 0);
    assert_eq!(initial.evidence_mix.total, 0);

    // Submit a schema: deterministic static structural elements plus one
    // inferred description.
    let schema_batch = app.next(Some(TaskKind::Schema), 1).expect("claim schema");
    assert_eq!(schema_batch.tasks.len(), 1);
    let schema = SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation: cite_in_source(REPORT_SOURCE, "src/server.rs", "pub struct RunSummary {"),
        description: Some("Run summary.".to_owned()),
        properties: BTreeMap::from([(
            "id".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: true,
                citation: cite_in_source(REPORT_SOURCE, "src/server.rs", "pub id: String,"),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        )]),
    };
    let schema_result = app
        .submit_fragment(&schema_batch.claim_id, &DraftFragment::Schema(schema))
        .expect("submit schema");
    assert_eq!(schema_result.proposed, 3);
    assert_eq!(schema_result.kept, 3);
    assert_eq!(schema_result.dropped, 0);

    // Claim the route: route coverage now reports one claimed route.
    let route_batch = app.next(Some(TaskKind::Route), 1).expect("claim route");
    assert_eq!(route_batch.tasks.len(), 1);
    let claimed = app.report().expect("report after claim");
    assert_eq!(claimed.route_coverage.claimed, 1);
    assert_eq!(claimed.route_coverage.pending, 0);

    // Submit a route with one kept operation, one kept response, one
    // dropped parameter (snippet mismatch), and one dropped status code
    // (missing file).
    let mut responses = BTreeMap::new();
    responses.insert(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: None,
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: cite_in_source(REPORT_SOURCE, "src/server.rs", "Json(summary)"),
            description: None,
            sse: None,
        },
    );
    responses.insert(
        "201".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: None,
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: Citation {
                file: "missing.rs".to_owned(),
                start_line: 1,
                end_line: 1,
                snippet: "missing".to_owned(),
            },
            description: None,
            sse: None,
        },
    );
    let route = RouteFragment {
        task_id: "route:GET /api/runs".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/api/runs".to_owned(),
        transport: Transport::Http,
        operation_citation: cite_in_source(REPORT_SOURCE, "src/server.rs", ".route(\"/api/runs\""),
        handler_citation: cite_in_source(REPORT_SOURCE, "src/server.rs", "async fn get_runs"),
        summary: None,
        description: None,
        security: None,
        security_alternatives: Vec::new(),
        parameters: vec![ParameterDraft {
            constraints: crate::core::fragment::Constraints::default(),
            name: "limit".to_owned(),
            location: ParameterLocation::Query,
            required: false,
            schema_type: SchemaType::Integer,
            format: None,
            pattern: None,
            citation: Citation {
                file: "src/server.rs".to_owned(),
                start_line: 1,
                end_line: 1,
                snippet: "not the first line".to_owned(),
            },
            description: None,
        }],
        request_body: None,
        responses,
    };
    let route_result = app
        .submit_fragment(
            &route_batch.claim_id,
            &DraftFragment::Route(Box::new(route)),
        )
        .expect("submit route");
    assert_eq!(route_result.proposed, 4);
    assert_eq!(route_result.kept, 2);
    assert_eq!(route_result.dropped, 2);

    app.assemble(false).expect("assemble workspace");

    // Mark the kept 200 response evidence as observed to exercise the
    // observed grade count in the scorecard.
    {
        let store = app.store_mut().expect("store");
        let mut row = store
            .get_verified_fragment("route:GET /api/runs")
            .expect("get route fragment")
            .expect("route fragment row");
        let mut evidence: FragmentEvidence =
            serde_json::from_str(&row.evidence_json).expect("parse evidence");
        let mut changed = false;
        for kept in &mut evidence.kept {
            if kept.pointer.ends_with("/responses/200") {
                kept.evidence = "observed:2".to_owned();
                changed = true;
            }
        }
        assert!(changed, "expected kept 200 response evidence");
        row.evidence_json = serde_json::to_string(&evidence).expect("serialize evidence");
        store
            .upsert_verified_fragment(&row)
            .expect("update route evidence");
    }

    // Add a hygiene requeue task and a finished probe run.
    {
        let store = app.store_mut().expect("store");
        let mut requeue = RequeuePayload::new("requeue:GET /api/runs", "GET /api/runs", "hygiene");
        requeue.hygiene_finding = Some("missing-operation-description".to_owned());
        let mut task = Task::pending("requeue:GET /api/runs", TaskKind::Requeue, "GET /api/runs");
        task.discovery_source = Some(DiscoverySource::AdapterStatic.as_str().to_owned());
        task.payload_json = Some(TaskPayload::Requeue(requeue).to_json().expect("json"));
        store.enqueue_task(&task).expect("enqueue requeue");
        let probe = crate::io::store::ProbeRun {
            id: None,
            base_url: "http://127.0.0.1:8080".to_owned(),
            started_at: "2026-01-01T00:00:00Z".to_owned(),
            finished_at: Some("2026-01-01T00:00:02Z".to_owned()),
            summary_json: Some(r#"{"confirmed":2}"#.to_owned()),
        };
        store.insert_probe_run(&probe).expect("insert probe run");
    }

    let report = app.report().expect("final report");
    let coverage = &report.route_coverage;
    assert_eq!(coverage.total, 2);
    // The route submission dropped 2 elements, so it stays claimed under
    // its lease (retryable) rather than done — see App::submit_fragment.
    assert_eq!(coverage.done, 0);
    assert_eq!(coverage.pending, 0);
    assert_eq!(coverage.claimed, 1);
    assert_eq!(coverage.excluded, 1);
    assert_eq!(coverage.excluded_reasons.len(), 1);
    assert_eq!(coverage.excluded_reasons.get("route_service"), Some(&1));

    let drops = &report.drop_rate;
    assert_eq!(drops.dropped, 2);
    assert_eq!(drops.kept, 5);
    assert_eq!(drops.proposed, 7);
    assert_eq!(
        drops.rate,
        Rate {
            numerator: 2,
            denominator: 7,
            basis_points: 2857,
        }
    );
    assert_eq!(drops.by_element_kind.get("param"), Some(&1));
    assert_eq!(drops.by_element_kind.get("statusCode"), Some(&1));
    assert_eq!(drops.by_drop_reason.get("fileMissing"), Some(&1));
    assert_eq!(drops.by_drop_reason.get("snippetMismatch"), Some(&1));

    let evidence = &report.evidence_mix;
    assert_eq!(evidence.total, 5);
    assert_eq!(evidence.static_count, 2);
    assert_eq!(evidence.cited, 1);
    assert_eq!(evidence.inferred, 1);
    assert_eq!(evidence.observed, 1);

    let hygiene = &report.hygiene;
    assert_eq!(hygiene.requeue_tasks, 1);
    assert_eq!(hygiene.pending, 1);
    assert_eq!(hygiene.claimed, 0);
    assert_eq!(hygiene.done, 0);
    assert_eq!(hygiene.excluded, 0);
    assert_eq!(hygiene.by_reason.get("hygiene"), Some(&1));
    assert_eq!(hygiene.by_reason.get("route_service"), None);
    assert_eq!(hygiene.hygiene_findings, 1);
    assert_eq!(
        hygiene
            .by_hygiene_finding
            .get("missing-operation-description"),
        Some(&1)
    );

    let probes = &report.probes;
    assert_eq!(probes.runs, 1);
    assert_eq!(probes.finished, 1);
    assert_eq!(probes.unfinished, 0);
    assert_eq!(probes.entries.len(), 1);
    assert_eq!(probes.entries[0].id, Some(1));
    assert_eq!(probes.entries[0].base_url, "http://127.0.0.1:8080");
    assert_eq!(
        probes.entries[0].summary,
        Some(serde_json::json!({"confirmed": 2}))
    );

    let completeness = &report.completeness;
    assert_eq!(
        completeness.by_status.values().sum::<usize>(),
        completeness.rows.len()
    );
    assert_eq!(
        completeness.totals.denominator,
        completeness.totals.known + completeness.totals.unknown
    );
    let row = |subject: &str, capability: &str| {
        completeness
            .rows
            .iter()
            .find(|row| row.subject == subject && row.capability == capability)
            .unwrap_or_else(|| panic!("missing {subject} / {capability}"))
    };
    // A `.route_service` exclusion is a served file, not an API
    // operation, so it is not-applicable rather than missing.
    assert_eq!(
        row("exclude:GET /operator", "operation").status,
        CompletenessStatus::NotApplicable
    );
    assert_eq!(
        row("exclude:GET /operator", "operation").reason.as_deref(),
        Some("non-API route (route_service)")
    );
    assert_eq!(
        row("route:GET /api/runs", "request_body").status,
        CompletenessStatus::NotApplicable
    );
    assert_eq!(
        row("route:GET /api/runs", "operation").status,
        CompletenessStatus::Known
    );
    assert_eq!(
        row("route:GET /api/runs", "live_verification").status,
        CompletenessStatus::Known
    );
    assert_eq!(
        row("route:GET /api/runs", "live_verification")
            .reason
            .as_deref(),
        Some("observed:2")
    );

    let json = serde_json::to_string(&report).expect("serialize final report");
    assert_eq!(
        json,
        serde_json::to_string(&app.report().expect("report again")).expect("serialize")
    );
    // Older report JSON without the completeness section still
    // deserializes (serde default).
    let mut legacy: serde_json::Value = serde_json::from_str(&json).expect("report value");
    legacy
        .as_object_mut()
        .expect("report object")
        .remove("completeness");
    let legacy: Report = serde_json::from_value(legacy).expect("legacy report");
    assert_eq!(legacy.completeness, CompletenessReport::default());
    // BTreeMap breakdown keys serialize deterministically sorted.
    let split = json
        .split("\"by_drop_reason\":{")
        .nth(1)
        .expect("by_drop_reason in JSON");
    assert!(
        split.find("\"fileMissing\"").expect("fileMissing key")
            < split
                .find("\"snippetMismatch\"")
                .expect("snippetMismatch key")
    );
}

#[test]
fn static_fallback_submits_and_assembles_under_x_static_fallback() {
    let source = r#"use axum::{Router, routing::get, response::Response};

pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(get_runs))
        .fallback(static_fallback)
}

async fn get_runs() -> &'static str { "ok" }
async fn static_fallback() -> Response { Response::default() }
"#;
    let (_dir, repo) = write_repo(&[("Cargo.toml", AXUM_CARGO), ("src/server.rs", source)]);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.routes_enqueued, 2);
    let batch = app
        .next(Some(TaskKind::Route), 10)
        .expect("claim route tasks");
    assert!(
        batch
            .tasks
            .iter()
            .any(|task| task.task_id == "route:GET /*"),
        "{:?}",
        batch.tasks
    );
    let operation_citation = cite_in_source(source, "src/server.rs", ".fallback(static_fallback)");
    let handler_citation = cite_in_source(source, "src/server.rs", "async fn static_fallback()");
    let fragment = DraftFragment::Route(Box::new(RouteFragment {
        task_id: "route:GET /*".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/*".to_owned(),
        transport: Transport::StaticFallback,
        operation_citation: operation_citation.clone(),
        handler_citation,
        summary: None,
        description: None,
        security: None,
        security_alternatives: Vec::new(),
        parameters: Vec::new(),
        request_body: None,
        responses: BTreeMap::from([(
            "default".to_owned(),
            ResponseDraft {
                items: None,
                content_type: None,
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: operation_citation,
                description: None,
                sse: None,
            },
        )]),
    }));
    let submitted = app
        .submit_fragment(&batch.claim_id, &fragment)
        .expect("submit fallback route");
    assert_eq!(submitted.task_id, "route:GET /*");
    assert_eq!(submitted.proposed, 2);
    assert_eq!(submitted.kept, 2);
    assert_eq!(submitted.dropped, 0);
    let kept_pointers: Vec<&str> = submitted
        .kept_elements
        .iter()
        .map(|record| record.pointer.as_str())
        .collect();
    assert_eq!(
        kept_pointers,
        ["/x-static-fallback", "/x-static-fallback/responses/default"]
    );

    let assembled = app.assemble(false).expect("assemble");
    assert!(
        assembled.yaml.contains("x-static-fallback:\n"),
        "{}",
        assembled.yaml
    );
    assert!(
        assembled
            .yaml
            .contains("  method: \"GET\"\n  path: \"/*\"\n  transport: \"static_fallback\"\n"),
        "{}",
        assembled.yaml
    );
    assert!(
        !assembled.yaml.contains("  \"/*\":\n"),
        "fallback must not be a paths key: {}",
        assembled.yaml
    );
    assert_eq!(assembled.paths, 0);
    assert_eq!(assembled.routes, 1);
    assert_eq!(assembled.counts.paths, 0);
    let evidence: serde_json::Value =
        serde_json::from_str(&assembled.evidence_json).expect("evidence json");
    assert_eq!(
        evidence["elements"]["/x-static-fallback"]["evidence"],
        "cited"
    );
    assert_eq!(
        evidence["elements"]["/x-static-fallback/responses/default"]["evidence"],
        "cited"
    );
    assert!(
        evidence["elements"].get("/paths/GET ~1*").is_none(),
        "legacy fallback pointer must not be emitted: {evidence}"
    );
}
