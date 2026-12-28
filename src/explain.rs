//! Provenance explanation for one operation, schema, property, task, or drop
//! (issue #109).
//!
//! `nasca explain TARGET` and the `nasca_explain` MCP tool answer "why does
//! this element have this evidence grade", "why was this element dropped", and
//! "why is this task in this state" from the stored workspace state only:
//! `tasks` rows and payloads (including persisted hygiene/semantic/type
//! findings in requeue payloads), `verified_fragments` drafts and kept-element
//! evidence, the append-only `drops` log, `probe_runs` summaries, and the
//! derived completeness report. Source files are never read: a citation's
//! snippet is quoted from the stored citation itself.
//!
//! # Target resolution
//!
//! [`ExplainQuery::target`] accepts one of:
//!
//! - a canonical RFC 6901 pointer, for example
//!   `/paths/GET ~1api~1runs/responses/200` or
//!   `/components/schemas/User/properties/email` (a prefix matches the element
//!   and everything beneath it; `/paths/GET /api/runs` is accepted as a
//!   lenient spelling when the route key is known);
//! - a route key, `GET /api/runs`;
//! - a schema name or property path, `User`, `User.email`, or `schema User`;
//! - a task id, `route:GET /api/runs`, `schema:User`, or `requeue:GET /api/runs`;
//! - optionally narrowed by an element kind filter ([`ExplainQuery::element_kind`]).
//!
//! Resolution is data-driven and deterministic: every interpretation is tried
//! against stored rows, matches are unioned, and an unresolved target lists up
//! to three nearest stored names as suggestions.

mod engine;
mod render;
mod resolve;
mod types;

pub use engine::explain;
pub use render::render_human;
#[cfg(test)]
use render::verification_state;
pub(crate) use render::{is_observed, matching_probe_runs, source_stage};
#[cfg(test)]
use resolve::edit_distance;
#[cfg(test)]
use resolve::{finding_from_requeue, unique_task_for_pointer};
#[cfg(test)]
use resolve::{pointer_matches, split_route_key};
pub use types::{
    DropExplanation, ElementExplanation, ExplainInputs, ExplainQuery, Explanation,
    FindingExplanation, ObservedRun, RequeueExplanation, TaskSummary,
};
pub use types::{
    STAGE_ADAPTER, STAGE_DRAFT, STAGE_INFERRED, STAGE_PROBE, STAGE_UNKNOWN, VERIFICATION_FRESH,
    VERIFICATION_STALE, VERIFICATION_UNKNOWN,
};

#[cfg(test)]
use crate::app::RequeuePayload;
#[cfg(test)]
use crate::core::discovery::Method;
#[cfg(test)]
use crate::io::store::{ProbeRun, Task, TaskKind};

#[cfg(test)]
mod tests;
