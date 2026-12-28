use super::model::{NegativeSpec, Step};
use super::outcome::{ProbeRunResult, StepOutcome};
use super::reconciler::Reconciler;
use crate::core::evidence::{ElementKind, Evidence};
use crate::core::fragment::{
    Citation, ParameterLocation, RouteFragment, SchemaFragment, SchemaType,
};
use crate::core::path_template::normalize_path_template;
use crate::core::probe::{NegativeVerdict, ObservedPresence, Place, PrimType, select_route};
use crate::io::pointer::{append_token, route_fragment_pointer};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

// ---------------------------------------------------------------------------
// T5.3: Verdict reconciliation against drafted fragments
// ---------------------------------------------------------------------------

/// Which drafted fragments one probe step reconciles against.
///
/// The caller (T5.4 `App::probe`) builds at most one target per step, for the
/// verified route that the step's method and path template choose, and
/// [`Self::matches_step`] finds the target again by the step's name.
#[derive(Debug, Clone)]
pub struct ProbeTarget<'a> {
    /// Step name from the probe plan this target reconciles.
    pub step_name: &'a str,
    /// Canonical route task id (`route:<METHOD> <path>`).
    pub route_task_id: &'a str,
    /// The drafted route fragment.
    pub route: &'a RouteFragment,
    /// Shared component schemas reachable from the route's `$ref`s, keyed by
    /// schema name (`RunSummary` -> `SchemaFragment`).
    pub schemas: BTreeMap<String, &'a SchemaFragment>,
}

impl ProbeTarget<'_> {
    /// Whether a method and path template are those of this target's route.
    ///
    /// Methods compare case-insensitively. In a path, every placeholder counts
    /// as `{}`, whatever its name, spelling (`{id}`, `:id`, `<int:id>`,
    /// `{{id}}`) or constraint (`{id:[0-9]+}`), and a trailing `?query` of the
    /// template does not count. Literal text must be equal.
    #[must_use]
    pub fn matches_route(&self, method: &str, path_template: &str) -> bool {
        has_template(self.route, method, path_template)
    }

    /// Whether this target was made for a probe step. The caller chooses the
    /// route of each step, so nothing but the step's name counts here: a step
    /// without a target must not take that of another step.
    #[must_use]
    pub fn matches_step(&self, step: &StepOutcome) -> bool {
        self.step_name == step.name.as_str()
    }
}

/// [`ProbeTarget::matches_route`] for a route.
pub(super) fn has_template(route: &RouteFragment, method: &str, path_template: &str) -> bool {
    route.method.as_str().eq_ignore_ascii_case(method)
        && canonical_step_path(path_template) == canonical_stored_path(&route.path)
}

/// The path of a stored route or of a contract with every placeholder as `{}`,
/// without constraints, empty segments and a trailing slash.
pub(crate) fn canonical_stored_path(path: &str) -> String {
    let template = normalize_path_template(path);
    let mut path = template.path;
    for name in &template.parameters {
        path = path.replace(&format!("{{{name}}}"), "{}");
    }
    crate::adapters::canonical_route_path(&path)
}

/// Which stored route a step confirms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StepRoute {
    /// The route at this index.
    One(usize),
    /// Several routes fit, and nothing says which one the step calls.
    Several,
    /// No route fits.
    Unknown,
}

/// The stored route that a step confirms.
///
/// An ordinary step finds a route by its method and path template. A negative
/// step names its operation as the contract does, so it finds a route by its
/// contract spelling first (`{id}` for a stored `{id:[0-9]+}`).
pub(crate) fn step_route(routes: &[(String, RouteFragment)], step: &Step) -> StepRoute {
    let fits = |fits: &dyn Fn(&RouteFragment) -> bool| -> Vec<bool> {
        routes.iter().map(|(_, route)| fits(route)).collect()
    };
    let path = step.operation_path();
    let mut calls = fits(&|route| has_template(route, step.method.as_str(), path));
    // A trailing slash counts only where it tells routes apart.
    let slash = path.split('?').next().unwrap_or(path).ends_with('/');
    let same_slash: Vec<bool> = routes
        .iter()
        .zip(&calls)
        .map(|((_, route), fits)| *fits && route.path.ends_with('/') == slash)
        .collect();
    if same_slash.contains(&true) {
        calls = same_slash;
    }
    let named = step.negative.as_ref().map(|negative| {
        let operation = normalize_path_template(&negative.operation).path;
        fits(&|route| {
            route.method.as_str() == step.method.as_str()
                && normalize_path_template(&route.path).path == operation
        })
    });
    match select_route(named.as_deref(), &calls) {
        Some(index) => StepRoute::One(index),
        None if calls.iter().chain(named.iter().flatten()).any(|fits| *fits) => StepRoute::Several,
        None => StepRoute::Unknown,
    }
}

/// Canonicalize a probe step path template for route matching.
///
/// Any query component after `?` is stripped first (route fragments carry
/// path templates only), then `{{var}}` placeholders collapse to `{}` (they
/// are not simple route placeholders), then the path is spelled as
/// [`canonical_stored_path`] does.
pub(crate) fn canonical_step_path(template: &str) -> String {
    let path = template
        .split_once('?')
        .map_or(template, |(path, _query)| path);
    canonical_stored_path(&collapse_placeholders(path))
}

/// Replace every `{{name}}` occurrence with `{}`.
pub(super) fn collapse_placeholders(template: &str) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) => {
                out.push_str("{}");
                rest = &after[end + 2..];
            }
            None => {
                // Unclosed: keep verbatim (T5.1 rejects these at parse time).
                out.push_str(rest);
                return out;
            }
        }
    }
    out.push_str(rest);
    out
}

/// One evidence upgrade produced by reconciliation.
///
/// Confirmed live observations upgrade the element to `observed(n)` while the
/// original `file:line` citation is preserved unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceUpdate {
    /// Fragment task owning the element (`route:...` or `schema:...`).
    pub task_id: String,
    /// Canonical RFC 6901 pointer of the upgraded element.
    pub pointer: String,
    /// Stable model spelling of the element kind.
    pub element_kind: String,
    /// New evidence grade spelling (`observed:<n>`), matching
    /// [`crate::app::KeptElementRecord::evidence`].
    pub evidence: String,
    /// The element's original citation, preserved unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
}

/// One mismatch requeue task produced by reconciliation.
///
/// Carries the real HTTP status and a sanitized response JSON excerpt so the
/// drafting agent can fix the fragment with live evidence. Never carries auth
/// header values or unsanitized secrets.
///
/// # Mapping to `app::RequeuePayload`
///
/// `io` does not depend on `app`, so callers persist a `ProbeRequeue` through
/// the helper accessors here:
///
/// - `RequeuePayload.task_id` = [`Self::requeue_task_id`] (`requeue:<target_key>`);
/// - `RequeuePayload.target_key` = [`Self::target_key`];
/// - `RequeuePayload.reason` = [`Self::verdict`] — the verdict spelling maps
///   directly to the stable `RequeuePayload.reason` code: `typeMismatch`,
///   `missingRequired`, `undocumentedField`, `unexpectedStatus`, or for a
///   negative step `invalidInputAccepted`, `invalidInputServerError` or
///   `invalidInputUnexpectedStatus`;
/// - `RequeuePayload.http_status` = [`Self::http_status`];
/// - `RequeuePayload.response_json` = [`Self::response_json_string`];
/// - `RequeuePayload.pointer` = [`Self::pointer`];
/// - `RequeuePayload.element_kind` = [`Self::element_kind`];
/// - `RequeuePayload.expected` = [`Self::expected`];
/// - `RequeuePayload.observed` = [`Self::observed`];
/// - `RequeuePayload.canonical_task_id` = [`Self::task_id`];
/// - `RequeuePayload.canonical_kind` / `source_kind` are populated by the
///   caller from the canonical task payload (`with_source_kind` in `app`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProbeRequeue {
    /// Fragment task id owning the mismatching element (`route:...` or
    /// `schema:...`).
    pub task_id: String,
    /// Canonical target key of the owning task (`METHOD /path` for routes or
    /// schema name for shared schemas).
    pub target_key: String,
    /// Canonical pointer of the mismatching element, when one is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
    /// Stable model spelling of the element kind, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_kind: Option<String>,
    /// Verdict spelling (`typeMismatch`, `missingRequired`,
    /// `undocumentedField`, `unexpectedStatus`), matching
    /// `RequeuePayload.reason`.
    pub verdict: String,
    /// What the drafted schema expected, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    /// What the live response showed, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<String>,
    /// The real HTTP status of the response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    /// Sanitized response JSON excerpt (see [`sanitize_response_json`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_json: Option<serde_json::Value>,
}

impl ProbeRequeue {
    /// Canonical requeue task id: `requeue:<target_key>`.
    ///
    /// Matches `app::RequeuePayload::task_id` and the `tasks.id` row for a
    /// requeued target.
    #[must_use]
    pub fn requeue_task_id(&self) -> String {
        format!("requeue:{}", self.target_key)
    }

    /// The sanitized response JSON serialized as the string stored in
    /// `app::RequeuePayload::response_json`, or `None` when there is no
    /// captured body.
    #[must_use]
    pub fn response_json_string(&self) -> Option<String> {
        self.response_json
            .as_ref()
            .and_then(|value| serde_json::to_string(value).ok())
    }
}

/// What one run observed at one contract element. Never holds response values.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ElementObservation {
    /// Canonical pointer.
    pub pointer: String,
    /// Stable model spelling of the element kind.
    pub element_kind: String,
    /// Verdict spelling (`confirmed`, `typeMismatch`, ...).
    pub verdict: String,
    /// The JSON type, status or media type seen; `None` when it was absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<String>,
}

/// Result of reconciling one probe run against drafted fragments.
///
/// Pure: no store writes, no HTTP. T5.4 persists [`Self::updates`] into
/// `verified_fragments.evidence_json` and enqueues [`Self::requeues`] as
/// requeue tasks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReconciliationResult {
    /// Evidence upgrades in canonical pointer order.
    pub updates: Vec<EvidenceUpdate>,
    /// Mismatch requeue tasks, deduplicated by `(task_id, pointer, verdict)`
    /// with the first witness's `http_status` and `response_json` retained.
    pub requeues: Vec<ProbeRequeue>,
    /// Every distinct observation, sorted. Unlike [`Self::updates`] and the
    /// requeue tasks, this keeps all mismatches of a target (issue #142).
    #[serde(default)]
    pub observations: Vec<ElementObservation>,
    /// Number of confirmed observations (including status/header checks).
    pub confirmed: usize,
    /// Number of mismatch observations.
    pub mismatched: usize,
    /// Steps that produced no reconciliation (errors, no target, no response).
    pub skipped: usize,
}

/// Current evidence grades by canonical pointer, used to increment existing
/// `observed(n)` counts on reconfirmation.
pub type ExistingEvidence = BTreeMap<String, Evidence>;

/// Map a drafted [`SchemaType`] to the probe model's [`PrimType`].
///
/// `Integer` and `Number` stay distinct tags, mirroring the Lean model (no
/// numeric coercion): a drafted `number` field observed with a JSON integer
/// is a `typeMismatch`.
#[must_use]
pub fn schema_type_to_prim(schema_type: SchemaType) -> PrimType {
    match schema_type {
        SchemaType::String => PrimType::String,
        SchemaType::Integer => PrimType::Int,
        SchemaType::Number => PrimType::Number,
        SchemaType::Boolean => PrimType::Bool,
        SchemaType::Array => PrimType::Array,
        SchemaType::Object => PrimType::Object,
        SchemaType::Null => PrimType::Null,
    }
}

/// Map a live JSON value to the probe model's [`PrimType`].
///
/// JSON integers map to [`PrimType::Int`] and non-integral numbers to
/// [`PrimType::Number`], mirroring the Lean model's distinct tags.
#[must_use]
pub fn json_value_to_prim(value: &serde_json::Value) -> PrimType {
    match value {
        serde_json::Value::Null => PrimType::Null,
        serde_json::Value::Bool(_) => PrimType::Bool,
        serde_json::Value::Number(number) => {
            if number.is_i64() || number.is_u64() {
                PrimType::Int
            } else {
                PrimType::Number
            }
        }
        serde_json::Value::String(_) => PrimType::String,
        serde_json::Value::Array(_) => PrimType::Array,
        serde_json::Value::Object(_) => PrimType::Object,
    }
}

/// Map a live JSON value to the probe model's [`ObservedPresence`].
#[must_use]
pub fn json_value_to_presence(value: Option<&serde_json::Value>) -> ObservedPresence {
    match value {
        None => ObservedPresence::Missing,
        Some(value) => ObservedPresence::Present(json_value_to_prim(value)),
    }
}

/// Reconcile one probe run against the drafted fragments it targeted.
///
/// For every step with a matching [`ProbeTarget`]:
///
/// - An unexpected HTTP status requeues the whole operation (verdict
///   `unexpectedStatus`) and upgrades nothing.
/// - When the status matched the plan but no response draft matches (exact
///   key, `NXX` range key, or `default`), the status element is requeued as
///   `undocumentedField` — no phantom `EvidenceUpdate` is emitted.
/// - Non-JSON routes (SSE/WebSocket/static-fallback transports, or a drafted
///   or observed response media type that is not JSON) are verified on status
///   code plus `Content-Type` only: when both media types exist they must be
///   compatible, otherwise the status element is requeued as `typeMismatch`
///   with no status update; when they agree or either is absent the status
///   element is confirmed. Parsed JSON is never used on non-JSON routes (the
///   T5.2 runner still attempts JSON parsing on any non-empty body; T5.3
///   simply ignores that parsed body unless the route is JSON).
/// - Empty or unparseable bodies on JSON routes requeue the response as
///   `typeMismatch` with observed `invalid-json` and no captured response JSON
///   when the draft expects a body (no status `EvidenceUpdate` is emitted for
///   that pointer); when no body is expected the status is confirmed.
/// - Non-object JSON bodies and dangling `$ref` responses requeue the
///   `/responses/{status}` pointer (`typeMismatch` / `undocumentedField`) and
///   likewise emit no status `EvidenceUpdate` for that pointer.
/// - JSON responses reconcile field-by-field against the drafted response
///   schema (shared `$ref` schema or inline properties), including nested
///   object properties and, when a non-empty array is observed, the first
///   array element's `/items`. An absent or empty array property skips
///   `/items` entirely (no confirm, no requeue). Confirmed fields upgrade
///   to `observed(n)` — through `$ref` into the shared schema itself — while
///   preserving their original citations. Mismatches requeue with the real
///   status and the once-sanitized response excerpt.
/// - Duplicate confirmations of the same pointer across steps accumulate on
///   one working evidence map, producing a single update per pointer with the
///   final cumulative grade (`observed:2`, or `existing observed:1` ->
///   `observed:3`).
/// - When `[auth]` is configured and the optional unauthenticated probe
///   returned `401`/`403` for a route declaring `security`, the security
///   element upgrades to `observed(n)`; any other unauthenticated status
///   requeues the security element.
///
/// Deterministic: updates sort by pointer, requeues deduplicate by
/// `(task_id, pointer, verdict)` and keep first-witness order. Deduplication
/// retains the first witness's `http_status` and `response_json`; later
/// witnesses with the same key are dropped even if their bodies differ.
#[must_use]
pub fn reconcile_run(
    run: &ProbeRunResult,
    targets: &[ProbeTarget<'_>],
    existing: &ExistingEvidence,
) -> ReconciliationResult {
    let mut reconciler = Reconciler {
        working: existing.clone(),
        updates: BTreeMap::new(),
        requeues: Vec::new(),
        observations: BTreeSet::new(),
        confirmed: 0,
        mismatched: 0,
        skipped: 0,
        step_status: None,
        sanitized_response: None,
    };
    for step in &run.steps {
        let Some(target) = targets
            .iter()
            .find(|target| target.matches_step(step))
            .cloned()
        else {
            reconciler.skipped += 1;
            continue;
        };
        reconciler.reconcile_step(step, &target);
    }
    let mut observations = reconciler.observations;
    observations.extend(reconciler.requeues.iter().filter_map(|requeue| {
        if is_negative_reason(&requeue.verdict) {
            // Recorded with its rule by `reconcile_negative_step`.
            return None;
        }
        Some(ElementObservation {
            pointer: requeue.pointer.clone()?,
            element_kind: requeue.element_kind.clone().unwrap_or_default(),
            verdict: requeue.verdict.clone(),
            observed: requeue.observed.clone(),
        })
    }));
    let mut seen = BTreeSet::new();
    // `Vec::retain` preserves the first witness in place, so the retained
    // requeue keeps its original `http_status` and `response_json`.
    reconciler.requeues.retain(|requeue| {
        seen.insert((
            requeue.task_id.clone(),
            requeue.pointer.clone(),
            requeue.verdict.clone(),
        ))
    });
    ReconciliationResult {
        updates: reconciler.updates.into_values().collect(),
        requeues: reconciler.requeues,
        observations: observations.into_iter().collect(),
        confirmed: reconciler.confirmed,
        mismatched: reconciler.mismatched,
        skipped: reconciler.skipped,
    }
}

/// Requeue reason and observation spelling of a judged negative step.
pub(super) const fn negative_reason(verdict: NegativeVerdict) -> Option<&'static str> {
    match verdict {
        NegativeVerdict::Rejected => Some("invalidInputRejected"),
        NegativeVerdict::Accepted => Some("invalidInputAccepted"),
        NegativeVerdict::ServerError => Some("invalidInputServerError"),
        NegativeVerdict::Unexpected => Some("invalidInputUnexpectedStatus"),
        NegativeVerdict::Blocked => None,
    }
}

fn is_negative_reason(reason: &str) -> bool {
    reason.starts_with("invalidInput")
}

/// Pointer and kind of the element that a negative step is about. A body field
/// is reported at the request body, because its schema can be shared.
pub(super) fn negative_element(
    route: &RouteFragment,
    negative: &NegativeSpec,
) -> (String, ElementKind) {
    let base = route_fragment_pointer(route);
    let location = match negative.place {
        Place::Body => {
            return if route.request_body.is_some() {
                (
                    append_token(&base, "requestBody"),
                    ElementKind::RequestField,
                )
            } else {
                (base, ElementKind::Operation)
            };
        }
        Place::Path => ParameterLocation::Path,
        Place::Query => ParameterLocation::Query,
        Place::Header => ParameterLocation::Header,
    };
    let same_name = |name: &str| match negative.place {
        Place::Header => name.eq_ignore_ascii_case(&negative.field),
        _ => name == negative.field,
    };
    match route
        .parameters
        .iter()
        .position(|parameter| parameter.location == location && same_name(&parameter.name))
    {
        Some(index) => (
            append_token(&append_token(&base, "parameters"), &index.to_string()),
            ElementKind::Param,
        ),
        None => (base, ElementKind::Operation),
    }
}
