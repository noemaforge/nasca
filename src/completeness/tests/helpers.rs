use super::*;

pub(super) fn citation(line: u32) -> Citation {
    Citation {
        file: "src/server.rs".to_owned(),
        start_line: line,
        end_line: line,
        snippet: format!("line {line}"),
    }
}

pub(super) fn response_with_schema() -> ResponseDraft {
    ResponseDraft {
        items: None,
        content_type: Some("application/json".to_owned()),
        schema_ref: Some("RunSummary".to_owned()),
        properties: BTreeMap::new(),
        headers: BTreeMap::new(),
        citation: citation(10),
        description: None,
        sse: None,
    }
}

pub(super) fn response_without_schema() -> ResponseDraft {
    ResponseDraft {
        items: None,
        content_type: None,
        schema_ref: None,
        properties: BTreeMap::new(),
        headers: BTreeMap::new(),
        citation: citation(11),
        description: None,
        sse: None,
    }
}

pub(super) fn route_fragment(method: Method, path: &str) -> RouteFragment {
    RouteFragment {
        task_id: format!("route:{} {}", method.as_str(), path),
        method,
        operation_id: None,
        path: path.to_owned(),
        transport: Transport::Http,
        operation_citation: citation(1),
        handler_citation: citation(2),
        summary: None,
        description: None,
        security: None,
        parameters: Vec::new(),
        request_body: None,
        responses: BTreeMap::from([("200".to_owned(), response_with_schema())]),
        security_alternatives: Vec::new(),
    }
}

pub(super) fn route_payload(fragment: &RouteFragment, security: Option<bool>) -> RouteTaskPayload {
    RouteTaskPayload {
        task_id: fragment.task_id.clone(),
        method: fragment.method,
        path: fragment.path.clone(),
        transport: fragment.transport,
        discovery_source: DiscoverySource::AdapterStatic,
        source_spans: TaskSourceSpans::for_route(citation(1), Some(citation(2)), BTreeMap::new()),
        schema_index: Vec::new(),
        security: security.map(|requires_auth| SecurityHint { requires_auth }),
        view_name: None,
        path_constraints: BTreeMap::new(),
        schema_seeds: Vec::new(),
        schema_seed_unknown: Some(false),
        excluded_reason: None,
    }
}

pub(super) fn route_task(fragment: &RouteFragment, payload: &RouteTaskPayload) -> Task {
    let mut task = Task::pending(
        fragment.task_id.clone(),
        TaskKind::Route,
        format!("{} {}", fragment.method.as_str(), fragment.path),
    );
    task.transport = Some(fragment.transport.as_str().to_owned());
    task.discovery_source = Some(DiscoverySource::AdapterStatic.as_str().to_owned());
    task.status = TaskStatus::Done;
    task.payload_json = Some(
        TaskPayload::Route(payload.clone())
            .to_json()
            .expect("payload"),
    );
    task
}

pub(super) fn verified_route(fragment: &RouteFragment, kept: &[(&str, &str)]) -> VerifiedFragment {
    let evidence = FragmentEvidence {
        task_id: fragment.task_id.clone(),
        kind: "route".to_owned(),
        target_key: format!("{} {}", fragment.method.as_str(), fragment.path),
        kept: kept
            .iter()
            .map(|(pointer, evidence)| KeptElementRecord {
                pointer: (*pointer).to_owned(),
                element_kind: "operation".to_owned(),
                evidence: (*evidence).to_owned(),
                citation: None,
                depends_on: Vec::new(),
                gate_verified: false,
                dependency_status: None,
            })
            .collect(),
    };
    VerifiedFragment {
        task_id: fragment.task_id.clone(),
        kind: "route".to_owned(),
        target_key: format!("{} {}", fragment.method.as_str(), fragment.path),
        fragment_json: serde_json::to_string(&DraftFragment::Route(Box::new(fragment.clone())))
            .expect("fragment json"),
        evidence_json: serde_json::to_string(&evidence).expect("evidence json"),
        kept_element_count: kept.len(),
        updated_at: "2026-01-01T00:00:00Z".to_owned(),
        verified_commit: String::new(),
        nasca_version: String::new(),
        verified_at: "2026-01-01T00:00:00Z".to_owned(),
    }
}

pub(super) fn schema_fragment(name: &str, properties: &[&str]) -> SchemaFragment {
    SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: format!("schema:{name}"),
        name: name.to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation: citation(20),
        description: None,
        properties: properties
            .iter()
            .map(|property| {
                (
                    (*property).to_owned(),
                    PropertyDraft {
                        constraints: crate::core::fragment::Constraints::default(),
                        pattern: None,
                        nullable: false,
                        schema_type: SchemaType::String,
                        format: None,
                        schema_ref: None,
                        required: true,
                        citation: citation(21),
                        description: None,
                        properties: BTreeMap::new(),
                        items: None,
                    },
                )
            })
            .collect(),
    }
}

pub(super) fn schema_task(
    name: &str,
    status: TaskStatus,
    excluded_reason: Option<&str>,
    metadata: &[&str],
) -> Task {
    let payload = TaskPayload::Schema(SchemaTaskPayload {
        task_id: format!("schema:{name}"),
        schema_name: name.to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        discovery_source: DiscoverySource::AdapterStatic,
        source_spans: TaskSourceSpans {
            declaration_span: Some(citation(20)),
            property_metadata: metadata
                .iter()
                .map(|property| {
                    (
                        (*property).to_owned(),
                        AdapterProperty::new(*property, *property, SchemaType::String, true),
                    )
                })
                .collect(),
            ..TaskSourceSpans::default()
        },
        schema_index: Vec::new(),
        excluded_reason: excluded_reason.map(str::to_owned),
    });
    let mut task = Task::pending(format!("schema:{name}"), TaskKind::Schema, name.to_owned());
    task.status = status;
    task.payload_json = Some(payload.to_json().expect("schema payload"));
    task
}

pub(super) fn verified_schema(
    fragment: &SchemaFragment,
    kept: &[(&str, &str)],
) -> VerifiedFragment {
    let evidence = FragmentEvidence {
        task_id: fragment.task_id.clone(),
        kind: "schema".to_owned(),
        target_key: fragment.name.clone(),
        kept: kept
            .iter()
            .map(|(pointer, evidence)| KeptElementRecord {
                pointer: (*pointer).to_owned(),
                element_kind: "requestField".to_owned(),
                evidence: (*evidence).to_owned(),
                citation: None,
                depends_on: Vec::new(),
                gate_verified: false,
                dependency_status: None,
            })
            .collect(),
    };
    VerifiedFragment {
        task_id: fragment.task_id.clone(),
        kind: "schema".to_owned(),
        target_key: fragment.name.clone(),
        fragment_json: serde_json::to_string(&DraftFragment::Schema(fragment.clone()))
            .expect("schema json"),
        evidence_json: serde_json::to_string(&evidence).expect("evidence json"),
        kept_element_count: kept.len(),
        updated_at: "2026-01-01T00:00:00Z".to_owned(),
        verified_commit: String::new(),
        nasca_version: String::new(),
        verified_at: "2026-01-01T00:00:00Z".to_owned(),
    }
}

pub(super) fn meta(adapters: &[&str]) -> Meta {
    Meta {
        adapters_json: serde_json::to_string(adapters).expect("adapters json"),
        ..Meta::default()
    }
}

pub(super) fn exclusion_task(method: Method, path: &str, reason: &str) -> Task {
    let target = format!("{} {}", method.as_str(), path);
    let id = format!("exclude:{target}");
    let payload = TaskPayload::Requeue(crate::app::RequeuePayload::new(
        id.clone(),
        target.clone(),
        reason,
    ));
    let mut task = Task::pending(id, TaskKind::Requeue, target);
    task.status = TaskStatus::Excluded;
    task.payload_json = Some(payload.to_json().expect("requeue payload"));
    task
}

pub(super) fn pointer(base: &str, tokens: &[&str]) -> String {
    tokens.iter().fold(base.to_owned(), |pointer, token| {
        append_token(&pointer, token)
    })
}

pub(super) fn row<'a>(
    report: &'a CompletenessReport,
    subject: &str,
    capability: &str,
) -> &'a CompletenessRow {
    report
        .rows
        .iter()
        .find(|row| row.subject == subject && row.capability == capability)
        .unwrap_or_else(|| panic!("missing row {subject} / {capability}: {:?}", report.rows))
}
