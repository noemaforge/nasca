use super::*;
use crate::core::fragment::{Citation, ParameterDraft};

mod chaining;
mod placeholders;
mod validation;

fn citation() -> Citation {
    Citation {
        file: "src/api.rs".to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: "fn api() {}".to_owned(),
    }
}
fn prop(schema_type: SchemaType) -> PropertyDraft {
    PropertyDraft {
        constraints: crate::core::fragment::Constraints::default(),
        pattern: None,
        nullable: false,
        schema_type,
        format: None,
        schema_ref: None,
        required: true,
        citation: citation(),
        description: None,
        properties: BTreeMap::new(),
        items: None,
    }
}
fn scalar(_name: &str) -> PropertyDraft {
    prop(SchemaType::String)
}
fn response_inline(
    properties: BTreeMap<String, PropertyDraft>,
    status: &str,
) -> (String, ResponseDraft) {
    (
        status.to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: None,
            properties,
            headers: BTreeMap::new(),
            citation: citation(),
            description: None,
            sse: None,
        },
    )
}
fn response_ref(schema: &str, status: &str) -> (String, ResponseDraft) {
    (
        status.to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: Some(schema.to_owned()),
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: citation(),
            description: None,
            sse: None,
        },
    )
}
fn route(
    method: Method,
    path: &str,
    parameters: Vec<ParameterDraft>,
    request_body: Option<RequestBodyDraft>,
    responses: BTreeMap<String, ResponseDraft>,
) -> RouteFragment {
    RouteFragment {
        task_id: format!("route:{} {path}", method.as_str()),
        method,
        operation_id: None,
        path: path.to_owned(),
        transport: Transport::Http,
        operation_citation: citation(),
        handler_citation: citation(),
        summary: None,
        description: None,
        security: None,
        parameters,
        request_body,
        responses,
        security_alternatives: Vec::new(),
    }
}
fn schema(name: &str, properties: BTreeMap<String, PropertyDraft>) -> SchemaFragment {
    SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: format!("schema:{name}"),
        name: name.to_owned(),
        source_kind: crate::core::fragment::SourceKind::DeterministicStatic,
        citation: citation(),
        description: None,
        properties,
    }
}
fn schema_map(schemas: &[SchemaFragment]) -> BTreeMap<String, SchemaFragment> {
    schemas
        .iter()
        .map(|schema| (schema.name.clone(), schema.clone()))
        .collect()
}
fn plan_from(generated: &GeneratedProbePlan) -> ProbePlan {
    ProbePlan::from_toml_str(&generated.toml).expect("generated plan parses")
}
