use super::dependencies::{
    anchor_identifier_from_pointer, last_pointer_token, parent_pointer,
    schema_element_is_adapter_declared, schema_property_anchor_identifier, structural_facts_valid,
};
use super::error::AppError;
use super::payload_types::{PayloadError, TaskSourceSpans};
use super::probe_evidence::parse_exact_status_code;
use super::reverify::{security_target_for_pointer, sse_target_for_pointer};
use super::task_builders::TaskPayload;
use std::collections::{BTreeMap, BTreeSet};

use crate::adapters::AdapterEnumValue;
use crate::core::citation::DropReason;
use crate::core::evidence::{ElementKind, Evidence};
use crate::core::fragment::{
    Citation, Constraint, DraftFragment, EnumValue, SchemaFragment, SourceKind,
};
use crate::io::citation_reader::{
    AnchorRules, AnchorTarget, CitationReader, DroppedElement, ElementRequest, ElementResult,
    VerifiedElement,
};
use crate::io::pointer::{
    ElementConstraint, FragmentElement, append_token, flatten_fragment, request_body_items_depth,
    response_body_status, route_fragment_pointer, schema_pointer, unescape_token,
};
use crate::io::store::Task;

/// One element proposed to the citation gate for a fragment submission.
#[derive(Debug, Clone)]
pub(super) enum ProposedElement {
    /// Full element-aware verification through
    /// [`CitationReader::verify_element_citation`].
    Gated(ElementRequest),
    /// Rules 1–4 only (no stable code anchor exists for this element shape:
    /// an inline request body or a `default`/`NXX` response status).
    FactsOnly {
        kind: ElementKind,
        pointer: String,
        citation: Citation,
    },
    /// Uncited inferred-only description, gated on its parent element.
    Description { pointer: String, parent: String },
}

pub(super) fn stored_schema_source_kind_and_spans(
    task: &Task,
) -> Result<(SourceKind, TaskSourceSpans), AppError> {
    let raw = task.payload_json.as_deref().ok_or_else(|| {
        AppError::Payload(PayloadError::MissingPayload {
            task_id: task.id.clone(),
        })
    })?;
    let payload = TaskPayload::from_json(raw)?;
    match payload {
        TaskPayload::Schema(schema) => {
            if schema.task_id != task.id || schema.schema_name != task.target_key {
                return Err(AppError::Payload(PayloadError::InvalidPayload {
                    task_id: task.id.clone(),
                    reason: format!(
                        "schema payload identity task_id {:?} schema_name {:?} does not \
                         match task row {:?}/{:?}",
                        schema.task_id, schema.schema_name, task.id, task.target_key
                    ),
                }));
            }
            Ok((schema.source_kind, schema.source_spans))
        }
        other => Err(AppError::Payload(PayloadError::InvalidPayload {
            task_id: task.id.clone(),
            reason: format!(
                "expected schema task payload, found {} payload",
                other.kind().as_str()
            ),
        })),
    }
}

pub(super) fn build_proposed_elements(
    fragment: &DraftFragment,
    schema_source_kind: Option<SourceKind>,
    schema_source_spans: &TaskSourceSpans,
) -> Vec<ProposedElement> {
    let task_id = fragment.task_id().to_owned();
    let elements = flatten_fragment(fragment);
    let mut proposed = Vec::with_capacity(elements.len());
    let (constraints, elements): (Vec<_>, Vec<_>) = elements
        .into_iter()
        .partition(|element| element.constraint.is_some());
    for element in constraints {
        proposed.push(constraint_proposal(
            fragment,
            schema_source_kind,
            schema_source_spans,
            element,
        ));
    }
    match fragment {
        DraftFragment::Schema(schema) => {
            let schema_kind = schema_source_kind
                .expect("schema source kind is resolved from the claimed task before verification");
            for element in elements {
                match element.kind {
                    None => {
                        // Schema structural elements are gated through the
                        // identifier-anchor family; the canonical pointer
                        // identifies the schema location (drop rows record
                        // them as `requestField`). A property wire name
                        // derived from a container `rename_all` rule has no
                        // literal code token; when the claimed schema task
                        // payload carries typed property metadata, anchor on
                        // the Rust declaration identifier instead while the
                        // emitted property keeps its wire name.
                        let identifier = schema_property_anchor_identifier(
                            &element.pointer,
                            &schema.name,
                            &schema_source_spans.property_metadata,
                        )
                        .unwrap_or_else(|| anchor_identifier_from_pointer(&element.pointer));
                        let citation = element
                            .citation
                            .expect("flattened schema structural element is cited");
                        // Issue #131: the deterministic-static structural
                        // exemption is limited to elements the adapter
                        // actually declared. A drafted property absent from
                        // `property_metadata`/`property_spans` (an invented
                        // field, or an external `#[serde(flatten)]` shape the
                        // adapter could not resolve) is an ordinary LLM draft
                        // and must pass the full gate, anchor included.
                        let source_kind = if schema_kind == SourceKind::DeterministicStatic
                            && schema_element_is_adapter_declared(
                                &element.pointer,
                                &schema.name,
                                schema_source_spans,
                            ) {
                            SourceKind::DeterministicStatic
                        } else {
                            SourceKind::LlmDraft
                        };
                        proposed.push(ProposedElement::Gated(ElementRequest::new(
                            task_id.clone(),
                            ElementKind::RequestField,
                            element.pointer,
                            source_kind,
                            citation,
                            AnchorTarget::identifier(identifier),
                        )));
                    }
                    Some(ElementKind::Description) => {
                        proposed.push(description_proposal(&element));
                    }
                    Some(_) => {
                        unreachable!(
                            "schema flattening emits only structural or description elements"
                        )
                    }
                }
            }
        }
        DraftFragment::Route(route) => {
            let base = route_fragment_pointer(route);
            for element in elements {
                let kind = element
                    .kind
                    .expect("route flattening assigns concrete element kinds");
                if kind == ElementKind::Description {
                    proposed.push(description_proposal(&element));
                    continue;
                }
                let citation = element
                    .citation
                    .expect("flattened route structural element is cited");
                let pointer = element.pointer;
                match kind {
                    ElementKind::Operation => {
                        proposed.push(ProposedElement::Gated(ElementRequest::new(
                            task_id.clone(),
                            ElementKind::Operation,
                            pointer,
                            SourceKind::LlmDraft,
                            citation,
                            AnchorTarget::operation(route.method.as_str(), route.path.as_str()),
                        )));
                    }
                    ElementKind::Param => {
                        let index = last_pointer_token(&pointer).parse::<usize>();
                        let target = index
                            .ok()
                            .and_then(|index| route.parameters.get(index))
                            .map_or_else(
                                || AnchorTarget::identifier(""),
                                |parameter| {
                                    AnchorTarget::parameter(&parameter.name, parameter.location)
                                },
                            );
                        proposed.push(ProposedElement::Gated(ElementRequest::new(
                            task_id.clone(),
                            ElementKind::Param,
                            pointer,
                            SourceKind::LlmDraft,
                            citation,
                            target,
                        )));
                    }
                    ElementKind::RequestField => {
                        if pointer == append_token(&base, "requestBody") {
                            match route
                                .request_body
                                .as_ref()
                                .and_then(|body| body.schema_ref.as_deref())
                            {
                                // A `$ref` body anchors on the referenced
                                // schema identifier at the extraction site.
                                Some(schema_ref) => {
                                    proposed.push(ProposedElement::Gated(ElementRequest::new(
                                        task_id.clone(),
                                        ElementKind::RequestField,
                                        pointer,
                                        SourceKind::LlmDraft,
                                        citation,
                                        AnchorTarget::identifier(schema_ref),
                                    )));
                                }
                                // Inline or array body: no single identifier anchor;
                                // its fields/entries are anchored individually.
                                None => proposed.push(ProposedElement::FactsOnly {
                                    kind: ElementKind::RequestField,
                                    pointer,
                                    citation,
                                }),
                            }
                        } else if request_body_items_depth(&pointer).is_some_and(|depth| depth > 0)
                        {
                            match &element.ref_target {
                                Some(schema) => {
                                    proposed.push(ProposedElement::Gated(ElementRequest::new(
                                        task_id.clone(),
                                        ElementKind::RequestField,
                                        pointer,
                                        SourceKind::LlmDraft,
                                        citation,
                                        AnchorTarget::identifier(
                                            unescape_token(last_pointer_token(schema))
                                                .unwrap_or_default(),
                                        ),
                                    )));
                                }
                                None => proposed.push(ProposedElement::FactsOnly {
                                    kind: ElementKind::RequestField,
                                    pointer,
                                    citation,
                                }),
                            }
                        } else {
                            proposed.push(ProposedElement::Gated(ElementRequest::new(
                                task_id.clone(),
                                ElementKind::RequestField,
                                pointer.clone(),
                                SourceKind::LlmDraft,
                                citation,
                                AnchorTarget::identifier(anchor_identifier_from_pointer(&pointer)),
                            )));
                        }
                    }
                    ElementKind::StatusCode => {
                        let status =
                            unescape_token(last_pointer_token(&pointer)).unwrap_or_default();
                        match parse_exact_status_code(&status) {
                            Some(code) => {
                                proposed.push(ProposedElement::Gated(ElementRequest::new(
                                    task_id.clone(),
                                    ElementKind::StatusCode,
                                    pointer,
                                    SourceKind::LlmDraft,
                                    citation,
                                    AnchorTarget::status_code(code),
                                )));
                            }
                            None => proposed.push(ProposedElement::FactsOnly {
                                kind: ElementKind::StatusCode,
                                pointer,
                                citation,
                            }),
                        }
                    }
                    ElementKind::Header => {
                        let target = sse_target_for_pointer(route, &pointer)
                            .map(|(_, target)| target)
                            .unwrap_or_else(|| {
                                AnchorTarget::identifier(anchor_identifier_from_pointer(&pointer))
                            });
                        proposed.push(ProposedElement::Gated(ElementRequest::new(
                            task_id.clone(),
                            ElementKind::Header,
                            pointer.clone(),
                            SourceKind::LlmDraft,
                            citation,
                            target,
                        )));
                    }
                    ElementKind::ResponseField => {
                        if let Some((sse_kind, target)) = sse_target_for_pointer(route, &pointer) {
                            proposed.push(ProposedElement::Gated(ElementRequest::new(
                                task_id.clone(),
                                sse_kind,
                                pointer,
                                SourceKind::LlmDraft,
                                citation,
                                target,
                            )));
                            continue;
                        }
                        let entry = response_body_status(&pointer);
                        let target = match (entry, &element.ref_target) {
                            // The entries of a list have no name: the span shows
                            // their shared schema, or else the response.
                            (Some(_), Some(schema)) => AnchorTarget::identifier(
                                unescape_token(last_pointer_token(schema)).unwrap_or_default(),
                            ),
                            (Some((status, _)), None) => match parse_exact_status_code(&status) {
                                Some(code) => AnchorTarget::status_code(code),
                                None => {
                                    proposed.push(ProposedElement::FactsOnly {
                                        kind,
                                        pointer,
                                        citation,
                                    });
                                    continue;
                                }
                            },
                            (None, _) => {
                                AnchorTarget::identifier(anchor_identifier_from_pointer(&pointer))
                            }
                        };
                        proposed.push(ProposedElement::Gated(ElementRequest::new(
                            task_id.clone(),
                            ElementKind::ResponseField,
                            pointer,
                            SourceKind::LlmDraft,
                            citation,
                            target,
                        )));
                    }
                    ElementKind::Security => {
                        let target = security_target_for_pointer(route, &pointer);
                        proposed.push(ProposedElement::Gated(ElementRequest::new(
                            task_id.clone(),
                            ElementKind::Security,
                            pointer,
                            SourceKind::LlmDraft,
                            citation,
                            target,
                        )));
                    }
                    ElementKind::Description => {
                        unreachable!("descriptions are handled before structural elements")
                    }
                }
            }
        }
    }
    proposed
}

/// Compare the draft of an enum with the members that the adapter read. The
/// citation gate cannot see a value that is not in the draft.
pub(super) fn enum_mismatch(
    schema: &SchemaFragment,
    members: &[AdapterEnumValue],
) -> Option<String> {
    let first = members.first()?;
    if !first.value.fits(schema.schema_type) {
        let spelled = match first.value {
            EnumValue::Text(_) => "\"string\"",
            EnumValue::Number(_) => "\"integer\" or \"number\"",
        };
        return Some(format!(
            "its schema_type is {spelled}, not {:?}, and its members are values of `enum`, \
             not properties",
            schema.schema_type.as_str()
        ));
    }
    let values = &schema.constraints.values;
    let extra: Vec<String> = values
        .iter()
        .filter(|value| !members.iter().any(|member| member.value.same(&value.value)))
        .map(|value| value.value.to_string())
        .collect();
    if !extra.is_empty() {
        return Some(format!(
            "the draft lists {}, which is no member of the enum",
            extra.join(", ")
        ));
    }
    let missing: Vec<String> = members
        .iter()
        .filter(|member| !values.iter().any(|value| value.value.same(&member.value)))
        .map(|member| member.value.to_string())
        .collect();
    (!missing.is_empty()).then(|| {
        format!(
            "the draft leaves out {}, which the code allows",
            missing.join(", ")
        )
    })
}

/// The proposal for an allowed value, a bound or a pattern.
fn constraint_proposal(
    fragment: &DraftFragment,
    schema_source_kind: Option<SourceKind>,
    spans: &TaskSourceSpans,
    element: FragmentElement,
) -> ProposedElement {
    let ElementConstraint { parent, constraint } =
        element.constraint.expect("the element is a constraint");
    let mut names = Vec::new();
    let mut source_kind = SourceKind::LlmDraft;
    match fragment {
        DraftFragment::Schema(schema) => {
            names.extend(schema_property_anchor_identifier(
                &parent,
                &schema.name,
                &spans.property_metadata,
            ));
            // A member that the adapter read needs no anchor (issue #131), as
            // its wire name can follow from a rule on the enum.
            if schema_source_kind == Some(SourceKind::DeterministicStatic)
                && parent == schema_pointer(&schema.name)
                && let Constraint::Value(value) = &constraint
                && spans.enum_values.iter().any(|member| {
                    member.value.same(value) && element.citation.as_ref() == Some(&member.citation)
                })
            {
                source_kind = SourceKind::DeterministicStatic;
            }
            names.push(anchor_identifier_from_pointer(&parent));
        }
        DraftFragment::Route(route) => {
            let parameter = (element.kind == Some(ElementKind::Param))
                .then(|| last_pointer_token(&parent).parse::<usize>().ok())
                .flatten()
                .and_then(|index| route.parameters.get(index));
            names.push(parameter.map_or_else(
                || anchor_identifier_from_pointer(&parent),
                |parameter| parameter.name.clone(),
            ));
        }
    }
    ProposedElement::Gated(ElementRequest::new(
        fragment.task_id().to_owned(),
        element.kind.unwrap_or(ElementKind::RequestField),
        element.pointer,
        source_kind,
        element.citation.expect("a constraint is cited"),
        AnchorTarget::Constraint { constraint, names },
    ))
}

/// The `{element}/enum` of an allowed value.
pub(super) fn enum_of(proposal: &ProposedElement) -> Option<&str> {
    match proposal {
        ProposedElement::Gated(ElementRequest {
            pointer,
            target:
                AnchorTarget::Constraint {
                    constraint: Constraint::Value(_),
                    ..
                },
            ..
        }) => parent_pointer(pointer),
        _ => None,
    }
}

/// Drop the other values of an `enum` that lost one, with the reason of the
/// lost one: a shorter `enum` would refuse what the service accepts
/// ([`crate::core::constraint::kept_values`]).
fn drop_broken_enums(
    proposed: &[ProposedElement],
    kept: &mut Vec<VerifiedElement>,
    dropped: &mut Vec<DroppedElement>,
) {
    let enums: BTreeSet<&str> = proposed.iter().filter_map(enum_of).collect();
    let broken: BTreeMap<String, DropReason> = dropped
        .iter()
        .filter_map(|element| {
            let parent = parent_pointer(&element.pointer)?;
            enums
                .contains(parent)
                .then(|| (parent.to_owned(), element.drop_reason))
        })
        .collect();
    if broken.is_empty() {
        return;
    }
    for element in std::mem::take(kept) {
        match parent_pointer(&element.pointer).and_then(|parent| broken.get(parent)) {
            Some(reason) => dropped.push(DroppedElement {
                task_id: element.task_id,
                element_kind: element.element_kind,
                pointer: element.pointer,
                drop_reason: *reason,
                citation: element.citation,
                check: element.check,
            }),
            None => kept.push(element),
        }
    }
}

fn description_proposal(element: &FragmentElement) -> ProposedElement {
    let parent = parent_pointer(&element.pointer)
        .map(str::to_owned)
        .unwrap_or_default();
    ProposedElement::Description {
        pointer: element.pointer.clone(),
        parent,
    }
}

/// Verify all proposed elements: structural/facts-only elements first, then
/// uncited descriptions gated on whether their parent pointer was kept.
pub(super) fn verify_proposed_elements(
    reader: &CitationReader,
    rules: &AnchorRules<'_>,
    task_id: &str,
    proposed: &[ProposedElement],
) -> (Vec<VerifiedElement>, Vec<DroppedElement>) {
    let mut kept: Vec<VerifiedElement> = Vec::new();
    let mut dropped: Vec<DroppedElement> = Vec::new();
    let mut descriptions: Vec<(&str, &str)> = Vec::new();
    for element in proposed {
        match element {
            ProposedElement::Gated(request) => {
                match reader.verify_element_citation(request, rules) {
                    ElementResult::Kept(kept_element) => {
                        // Issue #131: a deterministic-static structural
                        // element is only exempt while its citation is
                        // structurally valid (file, range, span cap, snippet).
                        // Otherwise it is an ordinary LLM draft: the normal
                        // gate decides, dropping it with the first failing
                        // reason rather than trusting it as static.
                        if request.source_kind == SourceKind::DeterministicStatic
                            && !structural_facts_valid(kept_element.check.facts)
                        {
                            let drop_reason = kept_element
                                .check
                                .drop_reason()
                                .unwrap_or(DropReason::AnchorMismatch);
                            dropped.push(DroppedElement {
                                task_id: kept_element.task_id,
                                element_kind: kept_element.element_kind,
                                pointer: kept_element.pointer,
                                drop_reason,
                                citation: kept_element.citation,
                                check: kept_element.check,
                            });
                        } else {
                            kept.push(kept_element);
                        }
                    }
                    ElementResult::Dropped(dropped_element) => dropped.push(dropped_element),
                }
            }
            ProposedElement::FactsOnly {
                kind,
                pointer,
                citation,
            } => {
                // Rules 1–4 only: a permissive anchor predicate reports true
                // once confinement, range, span cap and snippet all hold.
                let check = reader.verify_citation(citation, &|_| true);
                if check.passed() {
                    kept.push(VerifiedElement {
                        task_id: task_id.to_owned(),
                        element_kind: *kind,
                        pointer: pointer.clone(),
                        citation: Some(citation.clone()),
                        evidence: Evidence::Cited,
                        check,
                    });
                } else {
                    let drop_reason = check.drop_reason().unwrap_or(DropReason::AnchorMismatch);
                    dropped.push(DroppedElement {
                        task_id: task_id.to_owned(),
                        element_kind: *kind,
                        pointer: pointer.clone(),
                        drop_reason,
                        citation: Some(citation.clone()),
                        check,
                    });
                }
            }
            ProposedElement::Description { pointer, parent } => {
                descriptions.push((pointer.as_str(), parent.as_str()));
            }
        }
    }
    drop_broken_enums(proposed, &mut kept, &mut dropped);
    let kept_pointers: BTreeSet<String> =
        kept.iter().map(|element| element.pointer.clone()).collect();
    for (pointer, parent) in descriptions {
        let parent_verified = kept_pointers.contains(parent);
        match reader.verify_description(task_id, pointer, parent_verified) {
            ElementResult::Kept(kept_element) => kept.push(kept_element),
            ElementResult::Dropped(dropped_element) => dropped.push(dropped_element),
        }
    }
    (kept, dropped)
}
