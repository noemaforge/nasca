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
use std::fs;
use std::path::Path;
use std::process::Command;

use nasca::adapters::AdapterProperty;
use nasca::app::{
    App, DependencyStats, FragmentEvidence, KeptElementRecord, RefreshOptions, SchemaIndexEntry,
    SchemaTaskInput, TaskPayload, build_route_task, build_schema_task,
};
use nasca::core::dependency::{DependencyKind, DependencyStatus};
use nasca::core::discovery::{DiscoverySource, Method, Transport};
use nasca::core::fragment::{
    Citation, DraftFragment, PropertyDraft, ResponseDraft, RouteFragment, SchemaFragment,
    SchemaType,
};
use nasca::explain::{ExplainQuery, render_human};
use nasca::io::store::{TaskKind, TaskStatus};
use tempfile::tempdir;

fn citation(file: &str, start: u32, end: u32, snippet: &str) -> Citation {
    Citation {
        file: file.to_owned(),
        start_line: start,
        end_line: end,
        snippet: snippet.to_owned(),
    }
}

fn write_file(root: &Path, relative: &str, contents: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, contents).expect("write fixture");
}

const IDS_SOURCE: &str = "pub struct RunId {\n    pub value: String,\n}\n";
const DOMAIN_SOURCE: &str = "pub struct RunSummary {\n    pub id: RunId,\n    pub seed: u64,\n}\n";

fn run_id_citation() -> Citation {
    // Header-only on purpose: a field-only change must still be noticed
    // through the member span below (review L10).
    citation("src/ids.rs", 1, 1, "pub struct RunId {")
}

fn run_id_value_citation() -> Citation {
    citation("src/ids.rs", 2, 2, "    pub value: String,")
}

fn summary_citation() -> Citation {
    citation("src/domain.rs", 1, 1, "pub struct RunSummary {")
}

fn id_property_citation() -> Citation {
    citation("src/domain.rs", 2, 2, "    pub id: RunId,")
}

fn seed_property_citation() -> Citation {
    citation("src/domain.rs", 3, 3, "    pub seed: u64,")
}

fn summary_fragment() -> SchemaFragment {
    SchemaFragment {
        constraints: nasca::core::fragment::Constraints::default(),
        schema_type: nasca::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: nasca::core::fragment::SourceKind::DeterministicStatic,
        citation: summary_citation(),
        description: None,
        properties: BTreeMap::from([
            (
                "id".to_owned(),
                PropertyDraft {
                    constraints: nasca::core::fragment::Constraints::default(),
                    pattern: None,
                    nullable: false,
                    schema_type: SchemaType::Object,
                    format: None,
                    schema_ref: None,
                    required: true,
                    citation: id_property_citation(),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                },
            ),
            (
                "seed".to_owned(),
                PropertyDraft {
                    constraints: nasca::core::fragment::Constraints::default(),
                    pattern: None,
                    nullable: false,
                    schema_type: SchemaType::Integer,
                    format: None,
                    schema_ref: None,
                    required: true,
                    citation: seed_property_citation(),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                },
            ),
        ]),
    }
}

/// Enqueue and submit the `RunSummary` schema whose `id` property references
/// `RunId`, returning the submission result.
fn submit_summary_with_type_dependency(app: &mut App) -> nasca::app::SubmitResult {
    let index = vec![
        SchemaIndexEntry::new("RunId")
            .with_task_id("schema:RunId")
            .with_citation(run_id_citation())
            .with_property_citation("value", run_id_value_citation()),
    ];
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
            .with_type_name(Some("RunId".to_owned()))
            .with_type_refs(["RunId".to_owned()]),
    )
    .with_property_metadata(
        "seed",
        AdapterProperty::new("seed", "seed", SchemaType::Integer, true),
    );
    let task = build_schema_task(&input, &index).expect("build schema task");
    app.store_mut()
        .expect("store")
        .enqueue_task(&task)
        .expect("enqueue schema task");
    let batch = app.next(Some(TaskKind::Schema), 10).expect("claim schema");
    app.submit_fragment(&batch.claim_id, &DraftFragment::Schema(summary_fragment()))
        .expect("submit schema")
}

fn kept<'a>(evidence: &'a FragmentEvidence, pointer: &str) -> &'a KeptElementRecord {
    evidence
        .kept
        .iter()
        .find(|record| record.pointer == pointer)
        .unwrap_or_else(|| panic!("missing kept element {pointer}: {evidence:?}"))
}

fn stored_evidence(app: &App, task_id: &str) -> FragmentEvidence {
    let row = app
        .store()
        .expect("store")
        .get_verified_fragment(task_id)
        .expect("get fragment")
        .unwrap_or_else(|| panic!("missing verified fragment {task_id}"));
    serde_json::from_str(&row.evidence_json).expect("parse evidence")
}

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

/// Write a minimal assembled pair (one schema element) whose evidence entry
/// carries `depends_on`, then run portable verification against `repo`.
fn standalone_report(
    repo: &Path,
    depends_on: serde_json::Value,
    strict: bool,
) -> nasca::standalone::StandaloneReport {
    write_file(
        repo,
        "src/ids.rs",
        "pub struct User {\n    pub id: RunId,\n}\n",
    );
    let spec = repo.join("openapi.yaml");
    fs::write(
        &spec,
        "openapi: \"3.1.0\"\ninfo:\n  title: \"Fixture\"\n  version: \"0.1.0\"\npaths: {}\ncomponents:\n  schemas:\n    User:\n      type: \"object\"\n",
    )
    .expect("write spec");
    let evidence = serde_json::json!({
        "openapi": "3.1.0",
        "format_version": "1.1",
        "$schema": "https://vimanam.dev/nasca/schemas/evidence-v1.schema.json",
        "elements": {
            "/components/schemas/User": {
                "evidence": "cited",
                "citation": {
                    "file": "src/ids.rs",
                    "start_line": 1,
                    "end_line": 1
                },
                "depends_on": depends_on
            }
        }
    });
    let evidence_path = repo.join("evidence.json");
    fs::write(
        &evidence_path,
        serde_json::to_string_pretty(&evidence).expect("evidence json"),
    )
    .expect("write evidence");
    nasca::standalone::run(&nasca::standalone::StandaloneOptions {
        spec,
        evidence: evidence_path,
        repo: repo.to_path_buf(),
        strict,
    })
    .expect("standalone run")
}

#[test]
fn standalone_checks_dependency_spans_and_strictness() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();

    // A dependency span inside the checkout verifies.
    let report = standalone_report(
        repo,
        serde_json::json!([{
            "file": "src/ids.rs", "start_line": 1, "end_line": 3,
            "kind": "type_definition", "name": "User"
        }]),
        false,
    );
    assert!(report.evidence_errors.is_empty(), "{report:?}");
    assert!(report.stale.is_empty(), "{report:?}");
    assert_eq!(report.exit_code, 0);

    // A missing dependency file is reported as dependencyStale; non-strict
    // runs still exit 0.
    let report = standalone_report(
        repo,
        serde_json::json!([{ "file": "src/missing.rs", "kind": "module" }]),
        false,
    );
    assert_eq!(report.exit_code, 0);
    assert!(
        report
            .stale
            .iter()
            .any(|stale| stale.reason == "dependencyStale"),
        "{report:?}"
    );

    // An out-of-range dependency is stale, and --strict exits 1.
    let report = standalone_report(
        repo,
        serde_json::json!([{
            "file": "src/ids.rs", "start_line": 1, "end_line": 99,
            "kind": "helper"
        }]),
        true,
    );
    assert_eq!(report.exit_code, 1);
    assert!(
        report
            .stale
            .iter()
            .any(|stale| stale.reason == "dependencyStale"),
        "{report:?}"
    );

    // Absolute and parent-traversing paths are rejected at parse time.
    for file in ["../secret.rs", "/etc/passwd"] {
        let report = standalone_report(
            repo,
            serde_json::json!([{ "file": file, "kind": "module" }]),
            false,
        );
        assert!(!report.evidence_errors.is_empty(), "{file}: {report:?}");
    }
}

#[test]
#[cfg(unix)]
fn standalone_dependency_symlink_escape_is_stale() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join("src")).expect("repo dirs");
    fs::write(dir.path().join("secret.rs"), "secret\n").expect("write outside file");
    std::os::unix::fs::symlink("../../secret.rs", repo.join("src/link.rs"))
        .expect("symlink escape");

    let report = standalone_report(
        &repo,
        serde_json::json!([{ "file": "src/link.rs", "kind": "module" }]),
        true,
    );
    assert_eq!(report.exit_code, 1);
    let stale = report
        .stale
        .iter()
        .find(|stale| stale.reason == "dependencyStale")
        .unwrap_or_else(|| panic!("expected dependencyStale: {report:?}"));
    assert!(
        stale
            .detail
            .as_deref()
            .is_some_and(|detail| detail.contains("escapes the repository")),
        "{stale:?}"
    );
}

const REFRESH_SERVER_SOURCE: &str = "use axum::{Router, routing::get, Json};\nuse serde::Serialize;\n\n#[derive(Debug, Serialize)]\npub struct RunSummary {\n    pub id: RunId,\n}\n\npub fn build() -> Router {\n    Router::new().route(\"/api/runs\", get(get_runs))\n}\n\nasync fn get_runs() -> Json<RunSummary> {\n    Json(RunSummary { id: RunId { value: \"x\".to_owned() } })\n}\n";

fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

fn git(repo: &Path, args: &[&str]) -> String {
    let home = std::env::temp_dir().join(format!(
        "nasca-issue103-git-home-{}-does-not-exist",
        std::process::id()
    ));
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(repo)
        .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
        .args(args)
        .stdin(std::process::Stdio::null());
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
        .env("GIT_CEILING_DIRECTORIES", std::env::temp_dir())
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"));
    let output = command.output().expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn commit(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

#[test]
fn refresh_reverifies_when_only_a_dependency_file_changed() {
    if !git_available() {
        eprintln!("skipping issue103 refresh test: git is not available");
        return;
    }
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    write_file(
        repo,
        "Cargo.toml",
        "[package]\nname = \"fixture\"\n\n[dependencies]\naxum = \"0.8\"\nserde = { version = \"1\", features = [\"derive\"] }\n",
    );
    write_file(repo, "src/ids.rs", IDS_SOURCE);
    write_file(repo, "src/server.rs", REFRESH_SERVER_SOURCE);
    git(repo, &["init", "-q"]);
    let _initial = commit(repo, "initial");
    let mut app = App::init(repo).expect("init workspace");
    app.discover(&[]).expect("discover");

    let declaration = citation("src/server.rs", 5, 5, "pub struct RunSummary {");
    let id_citation = citation("src/server.rs", 6, 6, "    pub id: RunId,");
    let id_pointer = "/components/schemas/RunSummary/properties/id".to_owned();
    let fragment = SchemaFragment {
        constraints: nasca::core::fragment::Constraints::default(),
        schema_type: nasca::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: nasca::core::fragment::SourceKind::DeterministicStatic,
        citation: declaration.clone(),
        description: None,
        properties: BTreeMap::from([(
            "id".to_owned(),
            PropertyDraft {
                constraints: nasca::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::Object,
                format: None,
                schema_ref: None,
                required: true,
                citation: id_citation.clone(),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        )]),
    };
    let records = vec![
        KeptElementRecord {
            pointer: "/components/schemas/RunSummary".to_owned(),
            element_kind: "requestField".to_owned(),
            evidence: "static".to_owned(),
            citation: Some(declaration),
            depends_on: Vec::new(),
            gate_verified: false,
            dependency_status: Some(DependencyStatus::Known),
        },
        KeptElementRecord {
            pointer: id_pointer.clone(),
            element_kind: "requestField".to_owned(),
            evidence: "cited".to_owned(),
            citation: Some(id_citation),
            depends_on: vec![
                nasca::core::dependency::Dependency::from_citation(
                    DependencyKind::TypeDefinition,
                    Some("RunId".to_owned()),
                    &run_id_citation(),
                ),
                nasca::core::dependency::Dependency::from_citation(
                    DependencyKind::TypeDefinition,
                    Some("RunId.value".to_owned()),
                    &run_id_value_citation(),
                ),
            ],
            gate_verified: false,
            dependency_status: Some(DependencyStatus::Known),
        },
    ];
    let evidence = FragmentEvidence {
        task_id: "schema:RunSummary".to_owned(),
        kind: "schema".to_owned(),
        target_key: "RunSummary".to_owned(),
        kept: records,
    };
    let row = nasca::app::verified_fragment_from_draft(
        &DraftFragment::Schema(fragment),
        serde_json::to_string(&evidence).expect("evidence json"),
        2,
        "2026-01-01T00:00:00Z",
    )
    .expect("verified fragment");
    app.store_mut()
        .expect("store")
        .upsert_verified_fragment(&row)
        .expect("seed verified row");

    // Only the dependency file changes: the row's own citation is untouched,
    // so refresh can only re-verify it through its dependency set.
    write_file(
        repo,
        "src/ids.rs",
        "pub struct RunId {\n    pub value: u64,\n}\n",
    );
    let summary = app.refresh(&RefreshOptions::new()).expect("refresh");
    assert!(
        summary.changed_schemas.contains(&"RunSummary".to_owned()),
        "dependency file change must mark RunSummary changed: {summary:?}"
    );
    assert!(
        summary
            .stale_elements
            .iter()
            .any(|stale| stale.pointer == id_pointer && stale.drop_reason == "dependencyStale"),
        "expected a dependencyStale element: {summary:?}"
    );
    assert!(
        summary
            .tasks_requeued
            .contains(&"requeue:RunSummary".to_owned()),
        "expected requeue:RunSummary: {summary:?}"
    );
    let requeue = app
        .store()
        .expect("store")
        .get_task("requeue:RunSummary")
        .expect("get requeue")
        .expect("requeue task");
    match TaskPayload::from_json(requeue.payload_json.as_deref().expect("payload"))
        .expect("parse requeue")
    {
        TaskPayload::Requeue(payload) => assert_eq!(payload.reason, "dependencyStale"),
        other => panic!("expected requeue payload, got {other:?}"),
    }
}

#[test]
fn report_counts_dependencies_by_kind_and_unknown() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    write_file(repo, "src/ids.rs", IDS_SOURCE);
    write_file(repo, "src/domain.rs", DOMAIN_SOURCE);
    let mut app = App::init(repo).expect("init workspace");
    submit_summary_with_type_dependency(&mut app);

    let report = app.report().expect("report");
    let dependencies: &DependencyStats = &report.dependencies;
    assert_eq!(dependencies.elements, 3, "{dependencies:?}");
    assert_eq!(dependencies.with_dependencies, 1, "{dependencies:?}");
    // The referenced type contributes its declaration and its member span.
    assert_eq!(dependencies.total, 2, "{dependencies:?}");
    assert_eq!(dependencies.by_kind.get("type_definition"), Some(&2));
    // The declaration and the untyped seed property are known-none.
    assert_eq!(dependencies.without_dependencies, 2, "{dependencies:?}");
    assert_eq!(dependencies.unknown, 0, "{dependencies:?}");
    assert_eq!(dependencies.partial, 0, "{dependencies:?}");
}
