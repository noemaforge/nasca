use super::*;
use crate::core::discovery::{Method, Transport};
use crate::core::fragment::{Citation, ParameterDraft, SchemaType};

fn citation() -> Citation {
    Citation {
        file: "src/server.rs".to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: "path".to_owned(),
    }
}

fn parameter(name: &str) -> ParameterDraft {
    ParameterDraft {
        constraints: crate::core::fragment::Constraints::default(),
        name: name.to_owned(),
        location: ParameterLocation::Path,
        required: true,
        schema_type: SchemaType::String,
        format: None,
        pattern: None,
        citation: citation(),
        description: None,
    }
}

fn route(path: &str, parameters: Vec<ParameterDraft>) -> RouteFragment {
    RouteFragment {
        task_id: format!("route:GET {path}"),
        method: Method::Get,
        operation_id: None,
        path: path.to_owned(),
        transport: Transport::Http,
        operation_citation: citation(),
        handler_citation: citation(),
        summary: None,
        description: None,
        security: None,
        parameters,
        request_body: None,
        responses: BTreeMap::new(),
        security_alternatives: Vec::new(),
    }
}

#[test]
fn matching_parameters_pass() {
    let template = crate::core::path_template::normalize_path_template("/users/{id}");
    let route = route("/users/{id}", vec![parameter("id")]);
    assert!(check_path_parameters(&route, &template).is_empty());
}

#[test]
fn missing_parameter_is_reported_with_constraint() {
    let template = crate::core::path_template::normalize_path_template(r"/users/{id:\d+}");
    let route = route("/users/{id}", Vec::new());
    let issues = check_path_parameters(&route, &template);
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].kind, PathParameterIssueKind::Missing);
    assert_eq!(issues[0].parameter, "id");
    assert_eq!(issues[0].constraint.as_deref(), Some(r"\d+"));
    assert!(issues[0].detail().contains(r"\d+"));
}

#[test]
fn undeclared_parameter_is_reported() {
    let template = crate::core::path_template::normalize_path_template("/users");
    let route = route("/users", vec![parameter("id")]);
    let issues = check_path_parameters(&route, &template);
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].kind, PathParameterIssueKind::Undeclared);
}

#[test]
fn duplicate_parameter_is_reported_once() {
    let template = crate::core::path_template::normalize_path_template("/users/{id}");
    let route = route("/users/{id}", vec![parameter("id"), parameter("id")]);
    let issues = check_path_parameters(&route, &template);
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].kind, PathParameterIssueKind::Duplicate);
}

#[test]
fn non_path_parameters_are_ignored() {
    let template = crate::core::path_template::normalize_path_template("/users/{id}");
    let mut query = parameter("id");
    query.location = ParameterLocation::Query;
    let route = route("/users/{id}", vec![query]);
    let issues = check_path_parameters(&route, &template);
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].kind, PathParameterIssueKind::Missing);
}
