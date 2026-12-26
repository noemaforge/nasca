//! Path-template parameter enforcement (issue #99).
//!
//! OpenAPI 3.1 requires every `{name}` in a path template to have exactly one
//! matching `in: path`, `required: true` parameter, and forbids an `in: path`
//! parameter that the template does not declare. This module compares a
//! route fragment's normalized path template with its drafted parameters and
//! reports the mismatches; App turns them into hygiene findings that requeue
//! the route (and skips the operation so an invalid spec is never emitted).
//!
//! [`crate::core::path_template`] owns the framework-spelling normalization;
//! this module only checks the normalized result.

use std::collections::BTreeMap;

use crate::core::fragment::{ParameterLocation, RouteFragment};
use crate::core::path_template::PathTemplate;

/// Hygiene finding code: a `{name}` in the path has no `in: path` parameter.
pub const FINDING_MISSING_PATH_PARAMETER: &str = "missing-path-parameter";
/// Hygiene finding code: an `in: path` parameter is not declared by the path.
pub const FINDING_UNDECLARED_PATH_PARAMETER: &str = "undeclared-path-parameter";
/// Hygiene finding code: an `in: path` parameter name is declared more than
/// once (OpenAPI requires unique `(name, in)` pairs).
pub const FINDING_DUPLICATE_PATH_PARAMETER: &str = "duplicate-path-parameter";
/// Hygiene finding code: the route path uses a framework form OpenAPI cannot
/// express faithfully (wildcard/catch-all, optional segment).
pub const FINDING_UNSUPPORTED_PATH_TEMPLATE: &str = "unsupported-path-template";
/// Hygiene finding code: two stored routes normalize to the same OpenAPI
/// operation (same method and path template).
pub const FINDING_DUPLICATE_PATH_TEMPLATE: &str = "duplicate-path-template";

/// Why a path template and its parameters disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PathParameterIssueKind {
    /// Template variable without a matching `in: path` parameter.
    Missing,
    /// `in: path` parameter the template does not declare.
    Undeclared,
    /// `in: path` parameter declared more than once.
    Duplicate,
}

impl PathParameterIssueKind {
    /// Stable finding code for this issue kind.
    #[must_use]
    pub const fn finding_kind(self) -> &'static str {
        match self {
            Self::Missing => FINDING_MISSING_PATH_PARAMETER,
            Self::Undeclared => FINDING_UNDECLARED_PATH_PARAMETER,
            Self::Duplicate => FINDING_DUPLICATE_PATH_PARAMETER,
        }
    }
}

/// One path-template/parameter mismatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathParameterIssue {
    /// Why the parameter set is wrong.
    pub kind: PathParameterIssueKind,
    /// Parameter name involved.
    pub parameter: String,
    /// Regex/converter constraint the source recorded for the parameter, when
    /// any (for example `\d+` from aiohttp `{id:\d+}`).
    pub constraint: Option<String>,
}

impl PathParameterIssue {
    /// Human-readable detail for the hygiene finding.
    #[must_use]
    pub fn detail(&self) -> String {
        match self.kind {
            PathParameterIssueKind::Missing => {
                let mut detail = format!(
                    "path template declares {{{}}} but the operation has no `in: path` parameter",
                    self.parameter
                );
                if let Some(constraint) = &self.constraint {
                    detail.push_str(&format!(" (source constraint: {constraint})"));
                }
                detail
            }
            PathParameterIssueKind::Undeclared => format!(
                "operation declares `in: path` parameter {:?} that the path template does not contain",
                self.parameter
            ),
            PathParameterIssueKind::Duplicate => format!(
                "operation declares `in: path` parameter {:?} more than once",
                self.parameter
            ),
        }
    }

    /// Observed-value label for the requeue payload.
    #[must_use]
    pub fn observed(&self) -> String {
        match self.kind {
            PathParameterIssueKind::Missing => "missing".to_owned(),
            PathParameterIssueKind::Undeclared => "undeclared in path template".to_owned(),
            PathParameterIssueKind::Duplicate => "duplicate".to_owned(),
        }
    }
}

/// Compare `route`'s drafted `in: path` parameters with `template`.
///
/// `template` must be the normalized template of `route.path` (assembly
/// normalizes first). Returns one issue per missing template variable, one per
/// undeclared parameter name, and one per duplicated parameter name, in
/// deterministic order.
#[must_use]
pub fn check_path_parameters(
    route: &RouteFragment,
    template: &PathTemplate,
) -> Vec<PathParameterIssue> {
    let mut declared: BTreeMap<&str, usize> = BTreeMap::new();
    for parameter in &route.parameters {
        if parameter.location == ParameterLocation::Path {
            *declared.entry(parameter.name.as_str()).or_default() += 1;
        }
    }
    let mut issues = Vec::new();
    for name in &template.parameters {
        let count = declared.get(name.as_str()).copied().unwrap_or(0);
        match count {
            0 => issues.push(PathParameterIssue {
                kind: PathParameterIssueKind::Missing,
                parameter: name.clone(),
                constraint: template.constraint(name).map(str::to_owned),
            }),
            1 => {}
            _ => issues.push(PathParameterIssue {
                kind: PathParameterIssueKind::Duplicate,
                parameter: name.clone(),
                constraint: template.constraint(name).map(str::to_owned),
            }),
        }
    }
    for (name, count) in declared {
        if !template.declares(name) {
            issues.push(PathParameterIssue {
                kind: PathParameterIssueKind::Undeclared,
                parameter: name.to_owned(),
                constraint: None,
            });
        } else if count > 1
            && !issues.iter().any(|issue| {
                issue.kind == PathParameterIssueKind::Duplicate && issue.parameter == name
            })
        {
            issues.push(PathParameterIssue {
                kind: PathParameterIssueKind::Duplicate,
                parameter: name.to_owned(),
                constraint: template.constraint(name).map(str::to_owned),
            });
        }
    }
    issues
}

#[cfg(test)]
mod tests {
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
}
