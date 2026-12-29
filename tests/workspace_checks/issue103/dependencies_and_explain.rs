//! End-to-end tests for issue #103: evidence dependencies beyond the directly
//! cited span.
//!
//! A citation proves a snippet at `file:line`, but a claim can also rest on
//! source outside that span (a referenced type definition, a handler helper, a
//! shared DTO, a `$ref` target). These tests submit fragments whose task
//! payload metadata names such dependencies, then change, move, or keep the
//! dependency source and check that re-verification/assembly requeues exactly
//! when the dependency no longer verifies.

use std::collections::BTreeMap;

use nasca::adapters::AdapterProperty;
use nasca::app::{
    App, FragmentEvidence, KeptElementRecord, SchemaIndexEntry, SchemaTaskInput, TaskPayload,
    build_route_task, build_schema_task,
};
use nasca::core::dependency::{DependencyKind, DependencyStatus};
use nasca::core::discovery::{DiscoverySource, Method, Transport};
use nasca::core::fragment::{
    DraftFragment, PropertyDraft, ResponseDraft, RouteFragment, SchemaFragment, SchemaType,
};
use nasca::explain::{ExplainQuery, render_human};
use nasca::io::store::{TaskKind, TaskStatus};
use tempfile::tempdir;

use super::helpers::*;

#[test]
fn schema_property_dependency_is_recorded_moved_and_invalidated() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    write_file(repo, "src/ids.rs", IDS_SOURCE);
    write_file(repo, "src/domain.rs", DOMAIN_SOURCE);
    let mut app = App::init(repo).expect("init workspace");

    let submitted = submit_summary_with_type_dependency(&mut app);
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
    let id_pointer = "/components/schemas/RunSummary/properties/id";
    let record = submitted
        .kept_elements
        .iter()
        .find(|record| record.pointer == id_pointer)
        .expect("id record");
    assert_eq!(record.dependency_state(), DependencyStatus::Known);
    assert_eq!(record.depends_on.len(), 2, "{record:?}");
    let dependency = record
        .depends_on
        .iter()
        .find(|dependency| dependency.name.as_deref() == Some("RunId"))
        .expect("declaration dependency");
    assert_eq!(dependency.kind, DependencyKind::TypeDefinition);
    assert_eq!(dependency.file, "src/ids.rs");
    assert_eq!(dependency.span(), Some((1, 1)));
    let member = record
        .depends_on
        .iter()
        .find(|dependency| dependency.name.as_deref() == Some("RunId.value"))
        .expect("member dependency");
    assert_eq!(member.span(), Some((2, 2)));
    // A property with metadata but no named type is known to have none.
    let seed_pointer = "/components/schemas/RunSummary/properties/seed";
    let seed = submitted
        .kept_elements
        .iter()
        .find(|record| record.pointer == seed_pointer)
        .expect("seed record");
    assert_eq!(seed.dependency_state(), DependencyStatus::Known);
    assert!(seed.depends_on.is_empty());

    // Unchanged dependency: clean verify.
    let clean = app.verify().expect("verify clean");
    assert!(clean.stale.is_empty(), "{clean:?}");
    assert!(clean.requeued_tasks.is_empty(), "{clean:?}");

    // The dependency moved: assemble relocates it instead of requeueing.
    write_file(
        repo,
        "src/ids.rs",
        &format!("// header\n// header\n{IDS_SOURCE}"),
    );
    let moved = app.verify().expect("verify moved");
    assert!(moved.stale.is_empty(), "{moved:?}");
    assert!(moved.requeued_tasks.is_empty(), "{moved:?}");
    let assembled = app.assemble(false).expect("assemble moved");
    assert!(assembled.stale.is_empty(), "{assembled:?}");
    assert!(assembled.requeue_task_ids.is_empty(), "{assembled:?}");
    let evidence = stored_evidence(&app, "schema:RunSummary");
    let moved = kept(&evidence, id_pointer);
    let span_of = |name: &str| {
        moved
            .depends_on
            .iter()
            .find(|dependency| dependency.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("missing dependency {name}: {moved:?}"))
            .span()
    };
    assert_eq!(span_of("RunId"), Some((3, 3)), "relocated declaration span");
    assert_eq!(
        span_of("RunId.value"),
        Some((4, 4)),
        "relocated member span"
    );

    // The dependency content changed: verify reports dependencyStale and
    // assemble drops the element and requeues its task.
    write_file(
        repo,
        "src/ids.rs",
        "// header\n// header\npub struct RunId {\n    pub value: u64,\n}\n",
    );
    let verified = app.verify().expect("verify changed");
    assert_eq!(verified.stale.len(), 1, "{verified:?}");
    let stale = &verified.stale[0];
    assert_eq!(stale.drop_reason, "dependencyStale");
    assert_eq!(stale.pointer, id_pointer);
    // The member span is what changed; the header declaration still verifies.
    assert_eq!(
        stale
            .dependency
            .as_ref()
            .and_then(|dep| dep.name.as_deref()),
        Some("RunId.value")
    );
    assert_eq!(stale.dependency_reason.as_deref(), Some("contentMismatch"));
    assert_eq!(verified.requeued_tasks, ["schema:RunSummary"]);
    assert_eq!(verified.requeue_task_ids, ["requeue:RunSummary"]);

    // Strict assembly fails on a dependency-stale element exactly like a
    // stale citation (review L5).
    let strict = app
        .assemble_with_options(&nasca::app::AssembleOptions {
            strict: true,
            ..nasca::app::AssembleOptions::default()
        })
        .expect_err("strict assemble must fail on a dependency-stale element");
    assert!(
        matches!(strict, nasca::app::AppError::StaleCitations { .. }),
        "{strict:?}"
    );

    let assembled = app.assemble(false).expect("assemble changed");
    assert_eq!(assembled.stale.len(), 1, "{assembled:?}");
    assert_eq!(assembled.requeue_task_ids, ["requeue:RunSummary"]);
    let sidecar: serde_json::Value =
        serde_json::from_str(&assembled.evidence_json).expect("sidecar json");
    assert!(
        sidecar["elements"].get(id_pointer).is_none(),
        "dependency-stale element leaked into the sidecar: {}",
        assembled.evidence_json
    );
    let evidence = stored_evidence(&app, "schema:RunSummary");
    assert!(
        evidence
            .kept
            .iter()
            .all(|record| record.pointer != id_pointer),
        "dependency-stale element stayed in evidence: {evidence:?}"
    );
    let requeue = app
        .store()
        .expect("store")
        .get_task("requeue:RunSummary")
        .expect("get requeue")
        .expect("requeue task");
    assert_eq!(requeue.kind, TaskKind::Requeue);
    assert_eq!(requeue.status, TaskStatus::Pending);
    match TaskPayload::from_json(requeue.payload_json.as_deref().expect("payload"))
        .expect("parse requeue")
    {
        TaskPayload::Requeue(payload) => {
            assert_eq!(payload.reason, "dependencyStale");
            assert_eq!(
                payload.canonical_task_id.as_deref(),
                Some("schema:RunSummary")
            );
            assert_eq!(payload.pointer.as_deref(), Some(id_pointer));
        }
        other => panic!("expected requeue payload, got {other:?}"),
    }
}

#[test]
fn route_operation_dependency_on_handler_helper() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    write_file(
        repo,
        "Cargo.toml",
        "[package]\nname = \"fixture\"\n\n[dependencies]\naxum = \"0.8\"\n",
    );
    let source = "use axum::{Router, routing::get};\n\npub fn build() -> Router {\n    Router::new().route(\"/api/runs\", get(get_runs))\n}\n\nasync fn get_runs() -> String {\n    let status: u16 = 200;\n    \"ok\".to_owned()\n}\n";
    write_file(repo, "src/server.rs", source);
    write_file(
        repo,
        "src/types.rs",
        "pub struct RunSummary {\n    pub id: String,\n}\n",
    );
    let mut app = App::init(repo).expect("init workspace");
    let run_summary = citation(
        "src/types.rs",
        1,
        3,
        "pub struct RunSummary {\n    pub id: String,\n}",
    );
    let index = vec![
        SchemaIndexEntry::new("RunSummary")
            .with_task_id("schema:RunSummary")
            .with_citation(run_summary),
    ];

    let operation = citation(
        "src/server.rs",
        4,
        4,
        "    Router::new().route(\"/api/runs\", get(get_runs))",
    );
    let handler = citation("src/server.rs", 7, 7, "async fn get_runs() -> String {");
    let status = citation("src/server.rs", 8, 8, "    let status: u16 = 200;");
    let mut input = nasca::app::RouteTaskInput::new(
        Method::Get,
        "/api/runs",
        Transport::Http,
        DiscoverySource::AdapterStatic,
        operation.clone(),
        Some(handler.clone()),
    );
    // The adapter analyzed the handler and found no schema seeds.
    input.schema_seed_unknown = Some(false);
    let task = build_route_task(&input, &index).expect("build route task");
    app.store_mut()
        .expect("store")
        .enqueue_task(&task)
        .expect("enqueue route");
    let batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
    let route = RouteFragment {
        task_id: "route:GET /api/runs".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/api/runs".to_owned(),
        transport: Transport::Http,
        operation_citation: operation,
        handler_citation: handler,
        summary: None,
        description: None,
        security: None,
        security_alternatives: Vec::new(),
        parameters: Vec::new(),
        request_body: None,
        responses: BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: Some("RunSummary".to_owned()),
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: status,
                description: None,
                sse: None,
            },
        )]),
    };
    let submitted = app
        .submit_fragment(&batch.claim_id, &DraftFragment::Route(Box::new(route)))
        .expect("submit route");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
    let operation_pointer = "/paths/GET ~1api~1runs";
    let record = submitted
        .kept_elements
        .iter()
        .find(|record| record.pointer == operation_pointer)
        .expect("operation record");
    assert_eq!(record.dependency_state(), DependencyStatus::Known);
    let helper = record
        .depends_on
        .iter()
        .find(|dependency| dependency.kind == DependencyKind::Helper)
        .expect("handler helper dependency");
    assert_eq!(helper.name.as_deref(), Some("get_runs"));
    assert_eq!(helper.span(), Some((7, 7)));
    // A `$ref` response depends on the referenced schema's declaration.
    let response = submitted
        .kept_elements
        .iter()
        .find(|record| record.pointer == "/paths/GET ~1api~1runs/responses/200")
        .expect("response record");
    assert!(
        response.depends_on.iter().any(|dependency| {
            dependency.kind == DependencyKind::SchemaRef
                && dependency.name.as_deref() == Some("RunSummary")
                && dependency.file == "src/types.rs"
        }),
        "{response:?}"
    );

    assert!(app.verify().expect("verify clean").stale.is_empty());

    write_file(
        repo,
        "src/server.rs",
        &source.replace(
            "async fn get_runs() -> String {",
            "async fn get_runs() -> u64 {",
        ),
    );
    let verified = app.verify().expect("verify changed handler");
    assert_eq!(verified.stale.len(), 1, "{verified:?}");
    assert_eq!(verified.stale[0].drop_reason, "dependencyStale");
    assert_eq!(verified.stale[0].pointer, operation_pointer);
    assert_eq!(verified.requeued_tasks, ["route:GET /api/runs"]);
}

#[test]
fn unknown_metadata_records_no_dependency_and_legacy_records_still_parse() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    write_file(repo, "src/domain.rs", DOMAIN_SOURCE);
    let mut app = App::init(repo).expect("init workspace");

    // No property metadata: the adapter never told us the property's type, so
    // the dependency set is unknown and nothing is fabricated.
    let input = SchemaTaskInput::new(
        "RunSummary",
        nasca::core::fragment::SourceKind::DeterministicStatic,
        summary_citation(),
    )
    .with_property_span("id", id_property_citation());
    let task = build_schema_task(&input, &[]).expect("build schema task");
    app.store_mut()
        .expect("store")
        .enqueue_task(&task)
        .expect("enqueue schema task");
    let batch = app.next(Some(TaskKind::Schema), 10).expect("claim schema");
    let submitted = app
        .submit_fragment(&batch.claim_id, &DraftFragment::Schema(summary_fragment()))
        .expect("submit schema");
    let id_pointer = "/components/schemas/RunSummary/properties/id";
    let record = submitted
        .kept_elements
        .iter()
        .find(|record| record.pointer == id_pointer)
        .expect("id record");
    assert_eq!(record.dependency_state(), DependencyStatus::Unknown);
    assert!(record.depends_on.is_empty(), "{record:?}");

    // The report keeps three disjoint buckets: with / without / unknown.
    let report = app.report().expect("report");
    assert_eq!(report.dependencies.elements, 3, "{:?}", report.dependencies);
    assert_eq!(report.dependencies.with_dependencies, 0);
    assert_eq!(report.dependencies.without_dependencies, 1);
    assert_eq!(report.dependencies.unknown, 2);
    assert_eq!(report.dependencies.partial, 0);

    // A record that has dependencies but an unknown status is `partial`, not
    // `unknown`: the buckets still partition every element (review L7).
    {
        let store = app.store_mut().expect("store");
        let mut row = store
            .get_verified_fragment("schema:RunSummary")
            .expect("get row")
            .expect("row");
        let mut evidence: FragmentEvidence =
            serde_json::from_str(&row.evidence_json).expect("evidence");
        let record = evidence
            .kept
            .iter_mut()
            .find(|record| record.pointer == id_pointer)
            .expect("id record");
        record.depends_on = vec![nasca::core::dependency::Dependency::from_citation(
            DependencyKind::TypeDefinition,
            Some("RunId".to_owned()),
            &run_id_citation(),
        )];
        record.dependency_status = Some(DependencyStatus::Unknown);
        row.evidence_json = serde_json::to_string(&evidence).expect("evidence json");
        store.upsert_verified_fragment(&row).expect("upsert");
    }
    let report = app.report().expect("report");
    assert_eq!(report.dependencies.with_dependencies, 1);
    assert_eq!(report.dependencies.partial, 1);
    assert_eq!(report.dependencies.unknown, 1);
    assert_eq!(report.dependencies.without_dependencies, 1);
    assert_eq!(
        report.dependencies.with_dependencies
            + report.dependencies.without_dependencies
            + report.dependencies.unknown,
        report.dependencies.elements
    );

    // A record written before dependency tracking parses with an empty,
    // unknown set (backward compatible serde defaults).
    let legacy: KeptElementRecord = serde_json::from_value(serde_json::json!({
        "pointer": "/components/schemas/RunSummary/properties/id",
        "element_kind": "requestField",
        "evidence": "cited",
        "citation": {
            "file": "src/domain.rs",
            "start_line": 2,
            "end_line": 2,
            "snippet": "    pub id: RunId,"
        }
    }))
    .expect("legacy record parses");
    assert!(legacy.depends_on.is_empty());
    assert_eq!(legacy.dependency_status, None);
    assert_eq!(legacy.dependency_state(), DependencyStatus::Unknown);

    // A record with dependencies roundtrips its explicit status.
    let modern: KeptElementRecord = serde_json::from_value(serde_json::json!({
        "pointer": "/components/schemas/RunSummary/properties/id",
        "element_kind": "requestField",
        "evidence": "cited",
        "depends_on": [{
            "file": "src/ids.rs",
            "start_line": 1,
            "end_line": 3,
            "kind": "type_definition",
            "name": "RunId",
            "snippet": "pub struct RunId {"
        }],
        "dependency_status": "known"
    }))
    .expect("modern record parses");
    assert_eq!(modern.dependency_state(), DependencyStatus::Known);
    assert_eq!(modern.depends_on[0].kind, DependencyKind::TypeDefinition);
    let roundtrip: KeptElementRecord =
        serde_json::from_str(&serde_json::to_string(&modern).expect("serialize"))
            .expect("roundtrip");
    assert_eq!(roundtrip, modern);
}

#[test]
fn explain_surfaces_dependencies() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    write_file(repo, "src/ids.rs", IDS_SOURCE);
    write_file(repo, "src/domain.rs", DOMAIN_SOURCE);
    let mut app = App::init(repo).expect("init workspace");
    submit_summary_with_type_dependency(&mut app);

    let pointer = "/components/schemas/RunSummary/properties/id";
    let explanation = app
        .explain(&ExplainQuery::new(pointer))
        .expect("explain property");
    assert!(explanation.resolved, "{explanation:?}");
    let element = explanation
        .evidence
        .iter()
        .find(|element| element.pointer == pointer)
        .expect("id element explanation");
    assert_eq!(element.depends_on.len(), 2, "{element:?}");
    assert!(
        element
            .depends_on
            .iter()
            .any(|dependency| dependency.name.as_deref() == Some("RunId"))
    );
    assert!(
        element
            .depends_on
            .iter()
            .any(|dependency| dependency.name.as_deref() == Some("RunId.value"))
    );
    assert_eq!(element.dependency_status.as_deref(), Some("known"));
    let human = render_human(&explanation);
    assert!(
        human.contains("depends on: type_definition RunId"),
        "{human}"
    );
}

#[test]
fn unknown_dependency_sets_are_rederived_on_assemble() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    write_file(repo, "src/ids.rs", IDS_SOURCE);
    write_file(repo, "src/domain.rs", DOMAIN_SOURCE);
    let mut app = App::init(repo).expect("init workspace");

    // Submit with typed metadata but no verified index yet: the referenced
    // type cannot be located, so the record is unknown and empty.
    let input = SchemaTaskInput::new(
        "RunSummary",
        nasca::core::fragment::SourceKind::DeterministicStatic,
        summary_citation(),
    )
    .with_property_span("id", id_property_citation())
    .with_property_span("seed", seed_property_citation())
    .with_property_metadata(
        "id",
        AdapterProperty::new("id", "id", SchemaType::Object, true)
            .with_type_name(Some("RunId".to_owned())),
    )
    .with_property_metadata(
        "seed",
        AdapterProperty::new("seed", "seed", SchemaType::Integer, true),
    );
    let task = build_schema_task(&input, &[]).expect("build schema task");
    app.store_mut()
        .expect("store")
        .enqueue_task(&task)
        .expect("enqueue schema task");
    let batch = app.next(Some(TaskKind::Schema), 10).expect("claim schema");
    app.submit_fragment(&batch.claim_id, &DraftFragment::Schema(summary_fragment()))
        .expect("submit schema");
    let id_pointer = "/components/schemas/RunSummary/properties/id";
    let before = stored_evidence(&app, "schema:RunSummary");
    assert_eq!(
        kept(&before, id_pointer).dependency_state(),
        DependencyStatus::Unknown
    );
    assert!(kept(&before, id_pointer).depends_on.is_empty());

    // Now RunId becomes verified (declaration + member spans). Assembly's
    // re-verification pass re-derives the previously unknown empty set.
    let run_id = SchemaFragment {
        constraints: nasca::core::fragment::Constraints::default(),
        schema_type: nasca::core::fragment::SchemaType::Object,
        task_id: "schema:RunId".to_owned(),
        name: "RunId".to_owned(),
        source_kind: nasca::core::fragment::SourceKind::DeterministicStatic,
        citation: run_id_citation(),
        description: None,
        properties: BTreeMap::from([(
            "value".to_owned(),
            PropertyDraft {
                constraints: nasca::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: true,
                citation: run_id_value_citation(),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        )]),
    };
    let run_id_pointer = "/components/schemas/RunId";
    let value_pointer = "/components/schemas/RunId/properties/value";
    let run_id_evidence = FragmentEvidence {
        task_id: "schema:RunId".to_owned(),
        kind: "schema".to_owned(),
        target_key: "RunId".to_owned(),
        kept: vec![
            KeptElementRecord {
                pointer: run_id_pointer.to_owned(),
                element_kind: "requestField".to_owned(),
                evidence: "static".to_owned(),
                citation: Some(run_id_citation()),
                depends_on: Vec::new(),
                gate_verified: false,
                dependency_status: Some(DependencyStatus::Known),
            },
            KeptElementRecord {
                pointer: value_pointer.to_owned(),
                element_kind: "requestField".to_owned(),
                evidence: "static".to_owned(),
                citation: Some(run_id_value_citation()),
                depends_on: Vec::new(),
                gate_verified: false,
                dependency_status: Some(DependencyStatus::Known),
            },
        ],
    };
    let run_id_row = nasca::app::verified_fragment_from_draft(
        &DraftFragment::Schema(run_id),
        serde_json::to_string(&run_id_evidence).expect("evidence json"),
        2,
        "2026-01-01T00:00:00Z",
    )
    .expect("run id row");
    app.store_mut()
        .expect("store")
        .upsert_verified_fragment(&run_id_row)
        .expect("seed run id row");

    let assembled = app.assemble(false).expect("assemble re-derives");
    assert!(assembled.stale.is_empty(), "{assembled:?}");
    let after = stored_evidence(&app, "schema:RunSummary");
    let record = kept(&after, id_pointer);
    assert_eq!(record.dependency_state(), DependencyStatus::Known);
    assert!(
        record
            .depends_on
            .iter()
            .any(|dependency| dependency.name.as_deref() == Some("RunId.value")),
        "{record:?}"
    );

    // A member-only change is now caught on the next assembly. The RunId
    // fragment's own property citation is stale too, but RunSummary is
    // requeued solely through its declared dependency.
    write_file(
        repo,
        "src/ids.rs",
        "pub struct RunId {\n    pub value: u64,\n}\n",
    );
    let assembled = app.assemble(false).expect("assemble changed");
    let dependency_stale = assembled
        .stale
        .iter()
        .find(|stale| stale.task_id == "schema:RunSummary")
        .unwrap_or_else(|| panic!("expected RunSummary stale: {assembled:?}"));
    assert_eq!(dependency_stale.drop_reason, "dependencyStale");
    assert_eq!(
        dependency_stale.dependency_reason.as_deref(),
        Some("contentMismatch")
    );
    assert!(
        assembled
            .requeue_task_ids
            .contains(&"requeue:RunSummary".to_owned()),
        "{assembled:?}"
    );
}
