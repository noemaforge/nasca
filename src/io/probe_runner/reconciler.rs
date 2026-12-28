use super::model::NegativeSpec;
use super::outcome::StepOutcome;
use super::reconcile::{
    ElementObservation, EvidenceUpdate, ProbeRequeue, ProbeTarget, json_value_to_presence,
    json_value_to_prim, negative_element, negative_reason, schema_type_to_prim,
};
use crate::core::discovery::Transport;
use crate::core::evidence::{ElementKind, Evidence};
use crate::core::fragment::{Citation, PropertyDraft, ResponseDraft, RouteFragment, SchemaType};
use crate::core::path_template::normalize_path_template;
use crate::core::probe::{
    Observation, ObservedPresence, PrimType, ProbeState, ProbeVerdict, confirm, reconcile_negative,
    verdict_of,
};
use crate::io::pointer::{append_token, route_fragment_pointer, schema_pointer};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Reconciler {
    /// Mutable working evidence grade map seeded from `existing`, so repeated
    /// confirmations within one run accumulate rather than overwrite.
    pub(super) working: BTreeMap<String, Evidence>,
    /// One update per pointer, keyed by pointer for canonical order and
    /// cumulative merging.
    pub(super) updates: BTreeMap<String, EvidenceUpdate>,
    pub(super) requeues: Vec<ProbeRequeue>,
    /// Confirmed observations; mismatches are added from `requeues`.
    pub(super) observations: BTreeSet<ElementObservation>,
    pub(super) confirmed: usize,
    pub(super) mismatched: usize,
    pub(super) skipped: usize,
    /// Concrete HTTP status of the step currently being reconciled.
    pub(super) step_status: Option<u16>,
    /// Response JSON of the current step, sanitized once and reused for every
    /// requeue emitted while reconciling that step.
    pub(super) sanitized_response: Option<serde_json::Value>,
}

impl Reconciler {
    /// A negative step never changes evidence: a refusal does not show that an
    /// element is as drafted.
    fn reconcile_negative_step(
        &mut self,
        step: &StepOutcome,
        negative: &NegativeSpec,
        status: u16,
        target: &ProbeTarget<'_>,
    ) {
        let (pointer, kind) = negative_element(target.route, negative);
        let state = ProbeState {
            evidence: self
                .working
                .get(&pointer)
                .copied()
                .unwrap_or(Evidence::Cited),
            citation: None,
        };
        let outcome = reconcile_negative(negative.place, &step.expected_status, status, state);
        let Some(reason) = negative_reason(outcome.verdict) else {
            return;
        };
        self.observations.insert(ElementObservation {
            pointer: pointer.clone(),
            element_kind: kind.as_str().to_owned(),
            verdict: reason.to_owned(),
            observed: Some(negative.to_string()),
        });
        if !outcome.requeue {
            return;
        }
        self.mismatched += 1;
        let expected = if step.expected_status.is_empty() {
            "4xx".to_owned()
        } else {
            step.expected_status
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(",")
        };
        self.requeues.push(ProbeRequeue {
            task_id: target.route_task_id.to_owned(),
            target_key: target.route.target_key(),
            pointer: Some(pointer),
            element_kind: Some(kind.as_str().to_owned()),
            verdict: reason.to_owned(),
            expected: Some(format!("{expected} for input that breaks {negative}")),
            observed: Some(status.to_string()),
            http_status: Some(status),
            response_json: self.sanitized_response.clone(),
        });
    }

    pub(super) fn reconcile_step(&mut self, step: &StepOutcome, target: &ProbeTarget<'_>) {
        self.step_status = step.status;
        self.sanitized_response = step.response_json.as_ref().map(sanitize_response_json);
        let Some(status) = step.status else {
            self.skipped += 1;
            return;
        };
        if let Some(negative) = &step.negative {
            self.reconcile_negative_step(step, negative, status, target);
            return;
        }
        if !step.status_matched {
            self.mismatched += 1;
            self.requeues.push(ProbeRequeue {
                task_id: target.route_task_id.to_owned(),
                target_key: target.route.target_key(),
                pointer: Some(route_fragment_pointer(target.route)),
                element_kind: Some(ElementKind::Operation.as_str().to_owned()),
                verdict: ProbeVerdict::UnexpectedStatus.as_str().to_owned(),
                expected: Some(
                    step.expected_status
                        .iter()
                        .map(u16::to_string)
                        .collect::<Vec<_>>()
                        .join(","),
                ),
                observed: Some(status.to_string()),
                http_status: Some(status),
                response_json: self.sanitized_response.clone(),
            });
            return;
        }

        // Unauthenticated security check: 401/403 confirms the guard; any
        // other status requeues the security element.
        if let Some(unauthenticated) = step.unauthenticated_status
            && let Some(security) = target.route.security.as_ref()
            && (unauthenticated == 401 || unauthenticated == 403)
        {
            let pointer = append_token(&route_fragment_pointer(target.route), "security");
            self.confirm_element(
                &pointer,
                ElementKind::Security,
                target.route_task_id,
                Evidence::Cited,
                Some(security.citation.clone()),
                Some(unauthenticated.to_string()),
            );
        } else if let Some(unauthenticated) = step.unauthenticated_status
            && let Some(_security) = target.route.security.as_ref()
        {
            self.mismatched += 1;
            self.requeues.push(ProbeRequeue {
                task_id: target.route_task_id.to_owned(),
                target_key: target.route.target_key(),
                pointer: Some(append_token(
                    &route_fragment_pointer(target.route),
                    "security",
                )),
                element_kind: Some(ElementKind::Security.as_str().to_owned()),
                verdict: ProbeVerdict::UnexpectedStatus.as_str().to_owned(),
                expected: Some("401,403".to_owned()),
                observed: Some(unauthenticated.to_string()),
                http_status: Some(unauthenticated),
                response_json: None,
            });
        }

        let Some((matched_key, draft)) = match_response(target.route, status) else {
            // Status matched the plan but the fragment drafts no response for
            // it: requeue the status element as undocumented rather than
            // emitting a phantom pointer that does not exist in the fragment.
            let sanitized = self.sanitized_response.clone();
            self.mismatched += 1;
            self.requeues.push(ProbeRequeue {
                task_id: target.route_task_id.to_owned(),
                target_key: target.route.target_key(),
                pointer: Some(response_status_pointer(target.route, &status.to_string())),
                element_kind: Some(ElementKind::StatusCode.as_str().to_owned()),
                verdict: ProbeVerdict::UndocumentedField.as_str().to_owned(),
                expected: None,
                observed: Some(status.to_string()),
                http_status: Some(status),
                response_json: sanitized,
            });
            return;
        };

        let draft_content_type = draft.content_type.as_deref();
        let observed_content_type = step.response_content_type.as_deref();
        let non_json_route = target.route.transport != Transport::Http
            || draft_content_type.is_some_and(|content_type| !is_json_media_type(content_type))
            || observed_content_type.is_some_and(|content_type| !is_json_media_type(content_type));
        if non_json_route {
            if let (Some(draft_ct), Some(observed_ct)) = (draft_content_type, observed_content_type)
                && !media_types_compatible(draft_ct, observed_ct)
            {
                let sanitized = self.sanitized_response.clone();
                self.mismatched += 1;
                self.requeues.push(ProbeRequeue {
                    task_id: target.route_task_id.to_owned(),
                    target_key: target.route.target_key(),
                    pointer: Some(response_status_pointer(target.route, matched_key)),
                    element_kind: Some(ElementKind::StatusCode.as_str().to_owned()),
                    verdict: ProbeVerdict::TypeMismatch.as_str().to_owned(),
                    expected: Some(draft_ct.to_owned()),
                    observed: Some(observed_ct.to_owned()),
                    http_status: Some(status),
                    response_json: sanitized,
                });
                return;
            }
            // Agreement or an absent media type: confirm status only. The T5.2
            // runner still attempts JSON parsing on any non-empty body; T5.3
            // simply does not use parsed JSON for non-JSON routes.
            self.confirm_status(target, matched_key, draft);
            return;
        }

        let Some(response) = &step.response_json else {
            // Empty or unparseable body on a JSON route. `StepOutcome` exposes
            // only parsed JSON (`response_json: None`) plus the observed
            // Content-Type for both cases, so handle them deterministically.
            let expects_body =
                draft.has_schema() || observed_content_type.is_some_and(is_json_media_type);
            if expects_body {
                // Requeue the response status pointer instead of confirming
                // it: this body mismatch must not upgrade the same pointer.
                self.mismatched += 1;
                self.requeues.push(ProbeRequeue {
                    task_id: target.route_task_id.to_owned(),
                    target_key: target.route.target_key(),
                    pointer: Some(response_status_pointer(target.route, matched_key)),
                    // The pointer is the response status entry, which
                    // `flatten_route_fragment` types as `statusCode`; the
                    // requeue concerns that response body contract.
                    element_kind: Some(ElementKind::StatusCode.as_str().to_owned()),
                    verdict: ProbeVerdict::TypeMismatch.as_str().to_owned(),
                    expected: Some("json".to_owned()),
                    observed: Some("invalid-json".to_owned()),
                    http_status: Some(status),
                    response_json: None,
                });
            } else {
                self.confirm_status(target, matched_key, draft);
            }
            return;
        };

        self.reconcile_fields(status, target, matched_key, draft, response);
    }

    /// Confirm the response status element at the matched draft key while
    /// preserving the draft citation.
    fn confirm_status(
        &mut self,
        target: &ProbeTarget<'_>,
        matched_key: &str,
        draft: &ResponseDraft,
    ) {
        let pointer = response_status_pointer(target.route, matched_key);
        self.confirm_element(
            &pointer,
            ElementKind::StatusCode,
            target.route_task_id,
            Evidence::Cited,
            Some(draft.citation.clone()),
            self.step_status.map(|status| status.to_string()),
        );
    }

    /// Reconcile every field of a JSON response against the drafted schema.
    ///
    /// The status element is confirmed only when the body reaches field
    /// reconciliation: a body-level mismatch that requeues the
    /// `/responses/{status}` pointer (non-object body, dangling `$ref`) never
    /// emits a confirming `EvidenceUpdate` for that same pointer.
    fn reconcile_fields(
        &mut self,
        status: u16,
        target: &ProbeTarget<'_>,
        matched_key: &str,
        draft: &ResponseDraft,
        response: &serde_json::Value,
    ) {
        let response_ptr = response_status_pointer(target.route, matched_key);
        if let Some(items) = draft.items.as_deref() {
            let serde_json::Value::Array(entries) = response else {
                self.requeue_body(
                    status,
                    target,
                    response_ptr,
                    ProbeVerdict::TypeMismatch,
                    "array",
                    Some(prim_spelling(json_value_to_prim(response))),
                );
                return;
            };
            // As for an array property, an empty list says nothing about its
            // entries, and only the first entry is read.
            let shared = match items.schema_ref.as_deref() {
                Some(name) => match target.schemas.get(name) {
                    Some(schema) => Some(schema),
                    None => {
                        self.requeue_body(
                            status,
                            target,
                            response_ptr,
                            ProbeVerdict::UndocumentedField,
                            name,
                            None,
                        );
                        return;
                    }
                },
                None => None,
            };
            self.confirm_status(target, matched_key, draft);
            let Some(first) = entries.first() else {
                return;
            };
            let confirmed = self.reconcile_items(
                first,
                items,
                shared.map_or(items.schema_type, |schema| schema.schema_type),
                &append_token(&response_ptr, "items"),
                target.route_task_id,
                &target.route.target_key(),
                SchemaOrigin::Inline,
            );
            if confirmed
                && let Some(schema) = shared
                && let serde_json::Value::Object(entry) = first
            {
                self.reconcile_properties(
                    entry,
                    &schema.properties,
                    &schema_pointer(&schema.name),
                    &schema.task_id,
                    &schema.name,
                    SchemaOrigin::Shared,
                );
            }
            return;
        }
        let serde_json::Value::Object(object) = response else {
            // A non-object JSON body: requeue the response body as a type
            // mismatch, without confirming the status pointer.
            self.requeue_body(
                status,
                target,
                response_ptr,
                ProbeVerdict::TypeMismatch,
                "object",
                Some(prim_spelling(json_value_to_prim(response))),
            );
            return;
        };

        if let Some(schema_name) = draft.schema_ref.as_deref() {
            let Some(schema) = target.schemas.get(schema_name) else {
                // Dangling ref at probe time: requeue as undocumented, without
                // confirming the status pointer.
                self.requeue_body(
                    status,
                    target,
                    response_ptr,
                    ProbeVerdict::UndocumentedField,
                    schema_name,
                    None,
                );
                return;
            };
            self.confirm_status(target, matched_key, draft);
            let base = schema_pointer(schema_name);
            let schema_task = schema.task_id.as_str();
            self.reconcile_properties(
                object,
                &schema.properties,
                &base,
                schema_task,
                schema.name.as_str(),
                SchemaOrigin::Shared,
            );
        } else {
            self.confirm_status(target, matched_key, draft);
            let target_key = target.route.target_key();
            self.reconcile_properties(
                object,
                &draft.properties,
                &response_ptr,
                target.route_task_id,
                &target_key,
                SchemaOrigin::Inline,
            );
        }
    }

    /// Requeue the response status entry for a body that is not what the draft
    /// says.
    fn requeue_body(
        &mut self,
        status: u16,
        target: &ProbeTarget<'_>,
        response_ptr: String,
        verdict: ProbeVerdict,
        expected: &str,
        observed: Option<&str>,
    ) {
        let sanitized = self.sanitized_response.clone();
        self.mismatched += 1;
        self.requeues.push(ProbeRequeue {
            task_id: target.route_task_id.to_owned(),
            target_key: target.route.target_key(),
            pointer: Some(response_ptr),
            // The pointer is the response status entry, which
            // `flatten_route_fragment` types as `statusCode`.
            element_kind: Some(ElementKind::StatusCode.as_str().to_owned()),
            verdict: verdict.as_str().to_owned(),
            expected: Some(expected.to_owned()),
            observed: observed.map(str::to_owned),
            http_status: Some(status),
            response_json: sanitized,
        });
    }

    /// Reconcile the first entry of an array with the drafted `items`, whose
    /// type is `schema_type`, and say whether the type was confirmed.
    #[allow(clippy::too_many_arguments)]
    fn reconcile_items(
        &mut self,
        first: &serde_json::Value,
        items: &PropertyDraft,
        schema_type: SchemaType,
        items_pointer: &str,
        owning_task: &str,
        target_key: &str,
        origin: SchemaOrigin,
    ) -> bool {
        let element_kind = origin.element_kind();
        let presence = json_value_to_presence(Some(first));
        let expected = schema_type_to_prim(schema_type);
        let verdict = verdict_of(Observation {
            status_ok: true,
            expected: Some(expected),
            required: true,
            observed: presence,
        });
        if verdict != ProbeVerdict::Confirmed {
            let sanitized = self.sanitized_response.clone();
            self.mismatched += 1;
            self.requeues.push(ProbeRequeue {
                task_id: owning_task.to_owned(),
                target_key: target_key.to_owned(),
                pointer: Some(items_pointer.to_owned()),
                element_kind: Some(element_kind.as_str().to_owned()),
                verdict: verdict.as_str().to_owned(),
                expected: Some(prim_spelling(expected).to_owned()),
                observed: match presence {
                    ObservedPresence::Missing => None,
                    ObservedPresence::Present(prim) => Some(prim_spelling(prim).to_owned()),
                },
                http_status: self.step_status,
                response_json: sanitized,
            });
            return false;
        }
        self.confirm_element(
            items_pointer,
            element_kind,
            owning_task,
            origin.default_grade(schema_type),
            Some(items.citation.clone()),
            presence_spelling(presence),
        );
        if let serde_json::Value::Object(nested) = first
            && !items.properties.is_empty()
        {
            self.reconcile_properties(
                nested,
                &items.properties,
                items_pointer,
                owning_task,
                target_key,
                origin,
            );
        }
        true
    }

    /// Reconcile one object level: documented fields (recursing into nested
    /// objects and the first array element) and undocumented extras.
    fn reconcile_properties(
        &mut self,
        object: &serde_json::Map<String, serde_json::Value>,
        properties: &BTreeMap<String, PropertyDraft>,
        base_pointer: &str,
        owning_task: &str,
        target_key: &str,
        origin: SchemaOrigin,
    ) {
        let element_kind = origin.element_kind();
        for (name, draft) in properties {
            let observed = object.get(name);
            let presence = json_value_to_presence(observed);
            let expected = schema_type_to_prim(draft.schema_type);
            let observation = Observation {
                status_ok: true,
                expected: Some(expected),
                required: draft.required,
                observed: presence,
            };
            let verdict = verdict_of(observation);
            let pointer = append_token(&append_token(base_pointer, "properties"), name);
            if verdict == ProbeVerdict::Confirmed {
                self.confirm_element(
                    &pointer,
                    element_kind,
                    owning_task,
                    origin.default_grade(draft.schema_type),
                    Some(draft.citation.clone()),
                    presence_spelling(presence),
                );
                // Recurse into nested object properties.
                if let Some(serde_json::Value::Object(nested)) = observed
                    && !draft.properties.is_empty()
                {
                    self.reconcile_properties(
                        nested,
                        &draft.properties,
                        &pointer,
                        owning_task,
                        target_key,
                        origin,
                    );
                }
                // Reconcile the array `/items` element only when an element
                // was actually observed: an absent or empty array says nothing
                // about the element schema, so skip `/items` entirely (no
                // confirm and no requeue).
                if let Some(items) = draft.items.as_deref()
                    && let Some(first) = match observed {
                        Some(serde_json::Value::Array(elements)) => elements.first(),
                        _ => None,
                    }
                {
                    self.reconcile_items(
                        first,
                        items,
                        items.schema_type,
                        &append_token(&pointer, "items"),
                        owning_task,
                        target_key,
                        origin,
                    );
                }
            } else {
                let sanitized = self.sanitized_response.clone();
                self.mismatched += 1;
                self.requeues.push(ProbeRequeue {
                    task_id: owning_task.to_owned(),
                    target_key: target_key.to_owned(),
                    pointer: Some(pointer),
                    element_kind: Some(element_kind.as_str().to_owned()),
                    verdict: verdict.as_str().to_owned(),
                    expected: Some(prim_spelling(expected).to_owned()),
                    observed: match presence {
                        ObservedPresence::Missing => None,
                        ObservedPresence::Present(prim) => Some(prim_spelling(prim).to_owned()),
                    },
                    http_status: self.step_status,
                    response_json: sanitized,
                });
            }
        }

        // Undocumented extras present in the response.
        for (name, value) in object {
            if !properties.contains_key(name) {
                let sanitized = self.sanitized_response.clone();
                self.mismatched += 1;
                self.requeues.push(ProbeRequeue {
                    task_id: owning_task.to_owned(),
                    target_key: target_key.to_owned(),
                    pointer: Some(append_token(
                        &append_token(base_pointer, "properties"),
                        name,
                    )),
                    element_kind: Some(element_kind.as_str().to_owned()),
                    verdict: ProbeVerdict::UndocumentedField.as_str().to_owned(),
                    expected: None,
                    observed: Some(prim_spelling(json_value_to_prim(value)).to_owned()),
                    http_status: self.step_status,
                    response_json: sanitized,
                });
            }
        }
    }

    /// Record one confirmed element against the working evidence map: upgrade
    /// to `observed(n)`, preserve the original citation, and merge into the
    /// single update for that pointer.
    fn confirm_element(
        &mut self,
        pointer: &str,
        element_kind: ElementKind,
        task_id: &str,
        default_grade: Evidence,
        citation: Option<Citation>,
        observed: Option<String>,
    ) {
        self.confirmed += 1;
        self.observations.insert(ElementObservation {
            pointer: pointer.to_owned(),
            element_kind: element_kind.as_str().to_owned(),
            verdict: ProbeVerdict::Confirmed.as_str().to_owned(),
            observed,
        });
        let current = self.working.get(pointer).copied().unwrap_or(default_grade);
        let upgraded = confirm(current);
        self.working.insert(pointer.to_owned(), upgraded);
        self.updates.insert(
            pointer.to_owned(),
            EvidenceUpdate {
                task_id: task_id.to_owned(),
                pointer: pointer.to_owned(),
                element_kind: element_kind.as_str().to_owned(),
                evidence: upgraded.as_str(),
                citation,
            },
        );
    }
}

/// Where a drafted property lives: a shared `$ref` schema or an inline
/// response object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SchemaOrigin {
    Shared,
    Inline,
}

impl SchemaOrigin {
    /// Default grade for an element not present in `existing`: shared
    /// deterministic schemas are `static`, inline fields are `cited`.
    fn default_grade(self, _schema_type: SchemaType) -> Evidence {
        match self {
            Self::Shared => Evidence::Static,
            Self::Inline => Evidence::Cited,
        }
    }

    /// Element kind reported on probe updates and requeues for property/items
    /// observations. Every field the reconciler inspects was observed in a
    /// response body, so both origins report `responseField`, including
    /// properties of a shared `$ref` schema at
    /// `/components/schemas/<Name>/properties/<field>`. (The schema
    /// fragment's own kept records keep the submission-time `requestField`
    /// convention; updates are applied by pointer, so the reported kind does
    /// not need to match the stored record's kind.) `ResponseField` already
    /// exists in the formal `ElementKind` model, so this adds no model drift.
    fn element_kind(self) -> ElementKind {
        match self {
            Self::Shared | Self::Inline => ElementKind::ResponseField,
        }
    }
}

/// Find the response draft matching a concrete status, preferring the exact
/// key, then the `NXX` range key, then the `default` fallback. Returns the
/// matched map key alongside its draft so pointers target the key actually
/// stored in the fragment.
fn match_response(route: &RouteFragment, status: u16) -> Option<(&str, &ResponseDraft)> {
    let exact = status.to_string();
    if let Some((key, draft)) = route.responses.get_key_value(&exact) {
        return Some((key.as_str(), draft));
    }
    let range = format!("{}XX", status / 100);
    if let Some((key, draft)) = route.responses.get_key_value(&range) {
        return Some((key.as_str(), draft));
    }
    route
        .responses
        .get_key_value("default")
        .map(|(key, draft)| (key.as_str(), draft))
}

/// The body of a successful JSON response that the contract has, and the pointer
/// of that response in the assembled contract.
pub(crate) fn capturable<'a>(
    route: &RouteFragment,
    step: &'a StepOutcome,
) -> Option<(String, &'a serde_json::Value)> {
    let status = step
        .status
        .filter(|status| step.status_matched && (200..300).contains(status))?;
    let json = step
        .response_content_type
        .as_deref()
        .is_none_or(is_json_media_type);
    if !json
        || step.error.is_some()
        || step.negative.is_some()
        || route.transport != Transport::Http
    {
        return None;
    }
    let body = step.response_json.as_ref()?;
    let (key, _) = match_response(route, status)?;
    let mut route = route.clone();
    route.path = normalize_path_template(&route.path).path;
    Some((response_status_pointer(&route, key), body))
}

/// Canonical pointer of a response status entry under a route operation.
fn response_status_pointer(route: &RouteFragment, key: &str) -> String {
    let route_ptr = route_fragment_pointer(route);
    append_token(&append_token(&route_ptr, "responses"), key)
}

/// Normalize a media type for comparison: strip parameters after `;`, trim,
/// and lowercase.
fn normalized_media_type(content_type: &str) -> String {
    content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

/// Whether a media type is JSON (`application/json`, `application/foo+json`).
pub(crate) fn is_json_media_type(content_type: &str) -> bool {
    let mime = normalized_media_type(content_type);
    mime == "application/json" || mime.ends_with("+json")
}

/// Whether two media types are compatible for Content-Type verification:
/// normalized equality (parameters and case ignored), or both JSON media
/// types (so a drafted `application/json` matches an observed JSON media type
/// with parameters or a vendor `+json` spelling).
pub(super) fn media_types_compatible(draft: &str, observed: &str) -> bool {
    let draft = normalized_media_type(draft);
    let observed = normalized_media_type(observed);
    draft == observed || (is_json_media_type(&draft) && is_json_media_type(&observed))
}

/// Stable model spelling of a [`PrimType`].
fn presence_spelling(presence: ObservedPresence) -> Option<String> {
    match presence {
        ObservedPresence::Missing => None,
        ObservedPresence::Present(prim) => Some(prim_spelling(prim).to_owned()),
    }
}

fn prim_spelling(prim: PrimType) -> &'static str {
    match prim {
        PrimType::Null => "null",
        PrimType::Bool => "bool",
        PrimType::Int => "int",
        PrimType::Number => "number",
        PrimType::String => "string",
        PrimType::Array => "array",
        PrimType::Object => "object",
    }
}

impl ProbeVerdict {
    /// Stable model spelling of the verdict.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::TypeMismatch => "typeMismatch",
            Self::MissingRequired => "missingRequired",
            Self::UndocumentedField => "undocumentedField",
            Self::UnexpectedStatus => "unexpectedStatus",
        }
    }
}

/// Sanitize a live response JSON excerpt for a requeue task.
///
/// - Field names that look secret-bearing (`token`, `password`, `secret`,
///   `authorization`, `api_key`, `access_key`, `credentials`, `cookie`,
///   `set-cookie`, `jwt`, `passphrase`, `session`, `bearer`, plus `sessionId`,
///   case- and separator-insensitive, at any depth) are replaced with
///   `"[redacted]"`.
/// - Strings longer than 256 characters truncate with an ellipsis marker.
/// - Arrays keep at most 8 elements; objects keep at most 32 entries
///   (deterministically, since inputs are `BTreeMap`-ordered via serde_json
///   preserve_order off); nesting is capped at depth 6.
pub fn sanitize_response_json(value: &serde_json::Value) -> serde_json::Value {
    sanitize_value(value, 0)
}

fn sanitize_value(value: &serde_json::Value, depth: usize) -> serde_json::Value {
    const MAX_DEPTH: usize = 6;
    const MAX_ARRAY: usize = 8;
    const MAX_OBJECT: usize = 32;
    const MAX_STRING: usize = 256;
    match value {
        serde_json::Value::Null => serde_json::Value::Null,
        serde_json::Value::Bool(boolean) => serde_json::Value::Bool(*boolean),
        serde_json::Value::Number(number) => serde_json::Value::Number(number.clone()),
        serde_json::Value::String(text) => {
            if text.chars().count() > MAX_STRING {
                let truncated: String = text.chars().take(MAX_STRING).collect();
                serde_json::Value::String(format!("{truncated}…[truncated]"))
            } else {
                serde_json::Value::String(text.clone())
            }
        }
        serde_json::Value::Array(items) => {
            if depth >= MAX_DEPTH {
                return serde_json::Value::String("[depth-limit]".to_owned());
            }
            serde_json::Value::Array(
                items
                    .iter()
                    .take(MAX_ARRAY)
                    .map(|item| sanitize_value(item, depth + 1))
                    .collect(),
            )
        }
        serde_json::Value::Object(map) => {
            if depth >= MAX_DEPTH {
                return serde_json::Value::String("[depth-limit]".to_owned());
            }
            let mut out = serde_json::Map::new();
            for (key, item) in map.iter().take(MAX_OBJECT) {
                if is_secret_key(key) {
                    out.insert(
                        key.clone(),
                        serde_json::Value::String("[redacted]".to_owned()),
                    );
                } else {
                    out.insert(key.clone(), sanitize_value(item, depth + 1));
                }
            }
            serde_json::Value::Object(out)
        }
    }
}

/// Whether a field name looks secret-bearing.
fn is_secret_key(key: &str) -> bool {
    let normalized: String = key
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    matches!(
        normalized.as_str(),
        "token"
            | "tokens"
            | "password"
            | "passwd"
            | "secret"
            | "secrets"
            | "authorization"
            | "auth"
            | "apikey"
            | "apikeys"
            | "accesskey"
            | "accesskeys"
            | "credentials"
            | "credential"
            | "accesstoken"
            | "refreshtoken"
            | "sessionid"
            | "session"
            | "privatekey"
            | "cookie"
            | "setcookie"
            | "jwt"
            | "passphrase"
            | "bearer"
    ) || normalized.ends_with("token")
        || normalized.ends_with("password")
        || normalized.ends_with("secret")
        || normalized.ends_with("apikey")
        || normalized.ends_with("accesskey")
        || normalized.ends_with("privatekey")
        || normalized.ends_with("secretkey")
}
