//! Ordered HTTP probe runner with variable capture and localhost safety lock.
//!
//! This module owns the probe-plan parser and the localhost safety lock
//! (T5.1), the ordered HTTP runner with environment-variable expansion of
//! `[auth]`, `{{var}}` capture/substitution, bounded response handling, and
//! sanitized run summaries (T5.2), and verdict reconciliation against
//! `src/core/probe.rs` (T5.3). [`ProbeRunResult`] exposes the raw in-memory
//! response JSON and saved values for reconciliation while its `Serialize`
//! implementation emits only the sanitized [`ProbeRunSummary`].
//!
//! # `nasca.probe.toml` rules
//!
//! - **Base URL:** must be an absolute `http` or `https` URL with no embedded
//!   credentials, query string, fragment, or path component other than empty or
//!   `/` (it must be an origin; step paths are always joined at the origin
//!   root). Only `127.0.0.1`, `localhost`, and `[::1]` are allowed by default;
//!   any other host is refused unless both [`BaseUrlPolicy::allow_remote`] and
//!   [`BaseUrlPolicy::confirm_remote`] are set (the CLI pairs `--allow-remote`
//!   with `--confirm-remote`).
//! - **Auth:** optional `[auth]` table; `header` and `value` must be supplied
//!   together. Header values use `${ENV_VAR}` templates only: a value with no
//!   environment reference, a malformed placeholder, or a literal `$` is
//!   rejected so hardcoded secrets cannot be committed to a plan. Expansion
//!   happens at run time (T5.2); parsed plans retain only the raw template and
//!   never resolve or log secrets.
//! - **Steps:** at least one ordered `[[steps]]` entry. Names are non-empty,
//!   unique, and trimmed. Methods are canonicalized case-insensitively to the
//!   standard HTTP verbs in [`Method`]. Paths must start with `/`, must not
//!   start with `//`, and must not contain `\` (so the base host cannot be
//!   bypassed by URL resolution). The T5.2 runner additionally re-checks the
//!   resolved URL origin after joining and percent-encodes substituted
//!   placeholder segments.
//!   `json` and raw `body` are mutually exclusive. `expect_status` defaults to
//!   `[200]` and must contain HTTP status codes in `100..=599`.
//! - **Save and substitution:** `save` maps variable names to JSON paths that
//!   start with `$.` and use dotted fields with optional `[index]` segments
//!   (for example `$.items[0].id`). `{{var}}` placeholders may appear in step
//!   paths, header values, raw bodies, and JSON string values, and may only
//!   reference variables saved by an earlier step (`save` on the same step is
//!   not visible until its response arrives).
//! - **Unknown keys:** unknown fields in the plan, `[auth]`, or a step are
//!   rejected to catch typos early.

mod execute;
mod model;
mod outcome;
mod plan;
mod reconcile;
mod reconciler;

pub(crate) use execute::{
    PreparedRequest, encode_path_segment, http_agent, map_ureq_error, refusal_message, send_request,
};
pub use execute::{ProbeRunner, run_plan};
pub(crate) use model::fence_host;
pub use model::{
    AuthConfig, BaseUrlPolicy, EnvTemplateSegment, JsonPathSegment, Method, NegativeSpec,
    ProbeError, SaveSpec, Step, is_localhost_url, parse_env_template, validate_base_url,
};
pub use outcome::{
    DEFAULT_MAX_RESPONSE_SIZE, DEFAULT_PROBE_PLAN_FILE, DEFAULT_PROBE_TIMEOUT, NegativeSummary,
    PROBE_PLAN_VERSION, ProbeRunError, ProbeRunResult, ProbeRunSummary, RunOptions, StepOutcome,
    StepSummary,
};
pub use plan::ProbePlan;
pub use reconcile::{
    ElementObservation, EvidenceUpdate, ExistingEvidence, ProbeRequeue, ProbeTarget,
    ReconciliationResult, json_value_to_presence, json_value_to_prim, reconcile_run,
    schema_type_to_prim,
};
pub(crate) use reconcile::{StepRoute, canonical_step_path, canonical_stored_path, step_route};
pub use reconciler::sanitize_response_json;
pub(crate) use reconciler::{capturable, is_json_media_type};

#[cfg(test)]
use crate::core::discovery::Transport;
#[cfg(test)]
use crate::core::evidence::Evidence;
#[cfg(test)]
use crate::core::fence::{Caller, Grant};
#[cfg(test)]
use crate::core::fragment::{
    Citation, PropertyDraft, ResponseDraft, RouteFragment, SchemaFragment, SchemaType,
};
#[cfg(test)]
use reconcile::has_template;
#[cfg(test)]
use reconciler::media_types_compatible;
#[cfg(test)]
use std::collections::BTreeMap;
#[cfg(test)]
use url::Url;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod runner_tests;
