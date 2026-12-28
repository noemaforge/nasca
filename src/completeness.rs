//! Contract completeness report, separate from task completion (issue #102).
//!
//! `nasca report` already shows task completion ("7/7 routes done"), but a
//! route counts as done once it has an operation and one status code, even
//! with no parameters, request body or response shape. This module classifies
//! the stored contract elements into four honest states:
//!
//! - [`CompletenessStatus::Known`] - evidence exists (a verified operation,
//!   schema, response, parameter, security requirement, probe step, ...), or
//!   an explicit no-auth statement was read from source
//!   (`requires_auth = false`; the fragment has no no-auth element to cite).
//! - [`CompletenessStatus::Absent`] - we looked and the element is genuinely
//!   not there (a schema parked as unreachable, or no route referencing a
//!   schema once every route is terminal and no route exclusion is
//!   unresolved).
//! - [`CompletenessStatus::Unknown`] - it cannot be determined from stored
//!   state (a pending/claimed task, an unresolved route exclusion such as a
//!   `dynamic_url` or unresolved mount, a dropped element or inline child,
//!   unrecorded handler seeds, no probe run or a failed probe step, missing
//!   field metadata).
//! - [`CompletenessStatus::NotApplicable`] - the capability cannot apply
//!   (`GET`/`HEAD` has no request body, a `204`/`304`/`1xx` response has no
//!   content, a non-HTTP transport has no HTTP probe step, an unsupported
//!   framework has no adapter).
//!
//! `Absent` and `Unknown` are never conflated. Denominators exclude `Absent`
//! and `NotApplicable`, so a correct `204 No Content` is never counted as
//! missing: `denominator = known + unknown` and
//! `documented_basis_points = known / denominator`.
//!
//! Everything is derived from stored state only (`tasks` statuses and
//! payloads, `verified_fragments` drafts and evidence, `probe_runs` summaries,
//! and the `meta` adapter list); discovery and adapters are never re-run.

mod derive;
mod probe;
mod routes;
mod schemas;
mod types;

pub use derive::{derive_completeness, task_route_key};
pub(crate) use probe::is_ambiguous;
pub use types::{
    CompletenessCount, CompletenessGap, CompletenessReport, CompletenessRow, CompletenessStatus,
    CompletenessSummary, CompletenessTally,
};

#[cfg(test)]
use crate::adapters::REASON_UNREACHABLE_SCHEMA;
#[cfg(test)]
use crate::app::{FragmentEvidence, RouteTaskPayload, SchemaTaskPayload, TaskPayload};
#[cfg(test)]
use crate::core::discovery::{Method, Transport};
#[cfg(test)]
use crate::core::fragment::{DraftFragment, ParameterLocation, RouteFragment, SchemaFragment};
#[cfg(test)]
use crate::io::pointer::{append_token, route_fragment_pointer, schema_pointer};
#[cfg(test)]
use crate::io::store::{Meta, ProbeRun, Task, TaskKind, VerifiedFragment};
#[cfg(test)]
use probe::{path_skeleton, weakest_grade};
#[cfg(test)]
use serde::Deserialize;
#[cfg(test)]
use std::collections::BTreeMap;

/// Capability row: the operation itself (discovered, assembled or excluded).
pub const CAPABILITY_OPERATION: &str = "operation";
/// Capability row: security requirement or explicit no-auth statement.
pub const CAPABILITY_SECURITY: &str = "security";
/// Capability row: request body documented.
pub const CAPABILITY_REQUEST_BODY: &str = "request_body";
/// Capability row: every path parameter documented as `in: path`.
pub const CAPABILITY_PATH_PARAMETERS: &str = "path_parameters";
/// Capability row: response body schemas documented.
pub const CAPABILITY_RESPONSE_SCHEMA: &str = "response_schema";
/// Capability row: handler schema seeds known.
pub const CAPABILITY_HANDLER_SCHEMA: &str = "handler_schema";
/// Capability row: operation exercised by a live probe run.
pub const CAPABILITY_LIVE_VERIFICATION: &str = "live_verification";
/// Capability row: component schema declaration documented.
pub const CAPABILITY_SCHEMA: &str = "schema";
/// Capability row: schema fields documented with metadata.
pub const CAPABILITY_FIELDS: &str = "fields";
/// Capability row: schema referenced by at least one route.
pub const CAPABILITY_REFERENCED_BY_ROUTES: &str = "referenced_by_routes";
/// Capability row: framework adapter applicability for this workspace.
pub const CAPABILITY_ADAPTER: &str = "adapter";

/// Subject used for workspace-level rows.
pub const WORKSPACE_SUBJECT: &str = "workspace";

#[cfg(test)]
mod tests;
