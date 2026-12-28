use super::assemble::FragmentEvidence;
use super::error::AppError;
use super::payload_types::{SchemaIndexEntry, SourceSpan, TaskSourceSpans};
use super::task_builders::TaskPayload;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use crate::adapters::AdapterProperty;
use crate::core::citation::CitationFacts;
use crate::core::dependency::{Dependency, DependencyKind, DependencyStatus};
use crate::core::evidence::ElementKind;
use crate::core::fragment::{DraftFragment, SchemaFragment};
use crate::io::pointer::{
    FragmentElement, append_token, flatten_fragment, schema_pointer, unescape_token,
};
use crate::io::store::VerifiedFragment;

pub(super) fn last_pointer_token(pointer: &str) -> &str {
    pointer.rsplit('/').next().unwrap_or("")
}

/// Rules 1–4 hold: the cited file exists, the range is valid, the span is
/// within the anti-gaming cap, and the snippet matches. Rule 5 (the anchor)
/// is deliberately excluded: adapter-declared static elements are trusted
/// without it (issue #131), but only while these four hold.
pub(super) fn structural_facts_valid(facts: CitationFacts) -> bool {
    facts.file_exists && facts.range_valid && facts.span_within_cap && facts.snippet_matches
}

pub(super) fn parent_pointer(pointer: &str) -> Option<&str> {
    pointer
        .rsplit_once('/')
        .map(|(parent, _)| parent)
        .filter(|parent| !parent.is_empty())
}

/// Effective wire name of a schema property pointer, when the pointer names a
/// direct top-level property (or its `/items` chain):
/// `/components/schemas/{escaped_name}/properties/{wire}[/items...]`.
///
/// Nested inline fields do not qualify: adapter property metadata is flat per
/// top-level property.
fn schema_property_wire_name(pointer: &str, schema_name: &str) -> Option<String> {
    let prefix = append_token(&schema_pointer(schema_name), "properties");
    let rest = pointer.strip_prefix(&prefix)?.strip_prefix('/')?;
    let mut tokens = rest.split('/');
    let wire_token = tokens.next()?;
    if wire_token.is_empty() || !tokens.all(|token| token == "items") {
        return None;
    }
    unescape_token(wire_token).ok()
}

/// Whether a flattened schema structural pointer was declared by the adapter
/// that produced the claimed schema task (issue #131).
///
/// The schema declaration itself is adapter-discovered by construction. A
/// property is declared when its effective wire name appears in the task
/// payload's `property_metadata` or `property_spans`; anything else (an
/// invented field, a nested inline field, an external `#[serde(flatten)]`
/// shape) is not, and must pass the full citation gate instead of receiving
/// the deterministic-static structural exemption.
pub(super) fn schema_element_is_adapter_declared(
    pointer: &str,
    schema_name: &str,
    spans: &TaskSourceSpans,
) -> bool {
    if pointer == schema_pointer(schema_name) {
        return true;
    }
    schema_property_wire_name(pointer, schema_name).is_some_and(|wire_name| {
        spans.property_metadata.contains_key(&wire_name)
            || spans.property_spans.contains_key(&wire_name)
    })
}

/// Typed property metadata for a schema-level property pointer, when the
/// claimed schema task payload carries it.
///
/// Looks up only direct top-level properties (or their array `/items` chain):
/// the pointer must be `/components/schemas/{escaped_name}/properties/{wire}`
/// optionally followed by one or more `/items` tokens. Nested inline fields
/// keep their own wire/name token anchoring because property metadata is
/// flat per top-level property.
fn adapter_property_for_pointer<'a>(
    pointer: &str,
    schema_name: &str,
    property_metadata: &'a BTreeMap<String, AdapterProperty>,
) -> Option<&'a AdapterProperty> {
    let wire_name = schema_property_wire_name(pointer, schema_name)?;
    property_metadata.get(&wire_name)
}

/// Identifier anchor for a schema-level property pointer when the claimed
/// schema task payload carries typed property metadata.
///
/// Returns `Some(rust_name)` only when the metadata exists and
/// `rust_name != wire_name`; equal names fall through to the
/// pointer-derived identifier identically.
pub(super) fn schema_property_anchor_identifier(
    pointer: &str,
    schema_name: &str,
    property_metadata: &BTreeMap<String, AdapterProperty>,
) -> Option<String> {
    let wire_name = pointer
        .strip_prefix(&append_token(&schema_pointer(schema_name), "properties"))?
        .strip_prefix('/')?
        .split('/')
        .next()
        .and_then(|token| unescape_token(token).ok())?;
    let property = adapter_property_for_pointer(pointer, schema_name, property_metadata)?;
    if property.rust_name.is_empty() || property.rust_name == wire_name {
        return None;
    }
    Some(property.rust_name.clone())
}

/// One element's derived dependency set (issue #103).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct DerivedDependencies {
    /// Whether derivation had complete metadata.
    pub(super) status: DependencyStatus,
    /// Declared dependencies, sorted and deduplicated.
    pub(super) depends_on: Vec<Dependency>,
}

/// Shared empty metadata for payload-less derivation (never mutated).
static EMPTY_PROPERTY_METADATA: LazyLock<BTreeMap<String, AdapterProperty>> =
    LazyLock::new(BTreeMap::new);

/// Shared empty span map for payload-less derivation (never mutated).
static EMPTY_SOURCE_SPANS: LazyLock<BTreeMap<String, SourceSpan>> = LazyLock::new(BTreeMap::new);

/// Task-payload metadata dependency derivation reads.
///
/// Nothing here is re-read from source: adapters already recorded these spans
/// in the claimed task payload, and derivation only maps them onto elements.
struct DependencyMetadata<'a> {
    pub(super) schema_index: &'a [SchemaIndexEntry],
    pub(super) property_metadata: &'a BTreeMap<String, AdapterProperty>,
    pub(super) nearby_schema_spans: &'a BTreeMap<String, SourceSpan>,
    pub(super) handler_span: Option<&'a SourceSpan>,
    pub(super) schema_seeds: &'a [String],
    pub(super) schema_seed_unknown: Option<bool>,
}

impl<'a> DependencyMetadata<'a> {
    /// Read derivation metadata from the claimed task payload. `schema_index`
    /// is the effective verified `$ref` index: the fresh one computed at
    /// claim/submit time (mirroring `next`) when non-empty, otherwise the one
    /// stored in the payload.
    fn from_payload(
        payload: Option<&'a TaskPayload>,
        schema_index: &'a [SchemaIndexEntry],
    ) -> Self {
        let stored_index = payload.map(TaskPayload::schema_index).unwrap_or(&[]);
        let schema_index = if schema_index.is_empty() {
            stored_index
        } else {
            schema_index
        };
        match payload {
            Some(TaskPayload::Schema(schema)) => Self {
                schema_index,
                property_metadata: &schema.source_spans.property_metadata,
                nearby_schema_spans: &schema.source_spans.nearby_schema_spans,
                handler_span: None,
                schema_seeds: &[],
                schema_seed_unknown: None,
            },
            Some(TaskPayload::Route(route)) => Self {
                schema_index,
                property_metadata: &route.source_spans.property_metadata,
                nearby_schema_spans: &route.source_spans.nearby_schema_spans,
                handler_span: route.source_spans.handler_span.as_ref(),
                schema_seeds: &route.schema_seeds,
                schema_seed_unknown: route.schema_seed_unknown,
            },
            Some(TaskPayload::Requeue(requeue)) => Self {
                schema_index,
                property_metadata: &requeue.source_spans.property_metadata,
                nearby_schema_spans: &requeue.source_spans.nearby_schema_spans,
                handler_span: requeue.source_spans.handler_span.as_ref(),
                schema_seeds: &[],
                schema_seed_unknown: None,
            },
            None => Self {
                schema_index,
                property_metadata: &EMPTY_PROPERTY_METADATA,
                nearby_schema_spans: &EMPTY_SOURCE_SPANS,
                handler_span: None,
                schema_seeds: &[],
                schema_seed_unknown: None,
            },
        }
    }

    /// Every recorded span for the named schema: the declaration (with
    /// `declaration_kind`) plus its kept property declarations. `None` when
    /// the schema records no span at all, so callers can tell unknown from a
    /// known-empty set.
    fn schema_dependencies(
        &self,
        name: &str,
        declaration_kind: DependencyKind,
    ) -> Option<Vec<Dependency>> {
        let entry = self.schema_index.iter().find(|entry| entry.name == name)?;
        let mut dependencies = Vec::new();
        if let Some(citation) = &entry.citation {
            dependencies.push(Dependency::from_citation(
                declaration_kind,
                Some(name.to_owned()),
                citation,
            ));
        }
        for (property, citation) in &entry.property_citations {
            dependencies.push(Dependency::from_citation(
                DependencyKind::TypeDefinition,
                Some(format!("{name}.{property}")),
                citation,
            ));
        }
        (!dependencies.is_empty()).then_some(dependencies)
    }
}

/// Derive dependencies for every flattened element of `fragment` from the
/// claimed task's stored metadata (issue #103).
///
/// A `Known` status means the metadata was complete enough to decide (the
/// element has dependencies or provably none); `Unknown` means metadata was
/// missing or incomplete and no dependency is fabricated for it.
pub(super) fn derive_dependencies(
    fragment: &DraftFragment,
    payload: Option<&TaskPayload>,
    schema_index: &[SchemaIndexEntry],
) -> BTreeMap<String, DerivedDependencies> {
    let metadata = DependencyMetadata::from_payload(payload, schema_index);
    let mut derived = BTreeMap::new();
    for element in flatten_fragment(fragment) {
        if element.kind == Some(ElementKind::Description) {
            derived.insert(
                element.pointer,
                DerivedDependencies {
                    status: DependencyStatus::Known,
                    depends_on: Vec::new(),
                },
            );
            continue;
        }
        // The cited span is all that a constraint rests on.
        if element.constraint.is_some() {
            derived.insert(
                element.pointer,
                DerivedDependencies {
                    status: DependencyStatus::Known,
                    depends_on: Vec::new(),
                },
            );
            continue;
        }
        let dependencies = match fragment {
            DraftFragment::Schema(schema) => {
                schema_element_dependencies(&element, schema, &metadata)
            }
            DraftFragment::Route(_) => route_element_dependencies(&element, &metadata),
        };
        derived.insert(element.pointer, dependencies);
    }
    derived
}

/// Dependencies of one schema-fragment element: the named types its property
/// references, resolved to verified schema declarations.
fn schema_element_dependencies(
    element: &FragmentElement,
    schema: &SchemaFragment,
    metadata: &DependencyMetadata<'_>,
) -> DerivedDependencies {
    // The declaration itself is the cited span; no metadata maps further
    // source onto it.
    if element.pointer == schema_pointer(&schema.name) {
        return DerivedDependencies {
            status: DependencyStatus::Known,
            depends_on: Vec::new(),
        };
    }
    let Some(property) =
        adapter_property_for_pointer(&element.pointer, &schema.name, metadata.property_metadata)
    else {
        // No typed metadata for this property (legacy payload or nested inline
        // field): the dependency set is unknown, not provably empty.
        return DerivedDependencies {
            status: DependencyStatus::Unknown,
            depends_on: Vec::new(),
        };
    };
    let mut names: BTreeSet<String> = property.type_refs.iter().cloned().collect();
    if let Some(type_name) = &property.type_name {
        names.insert(type_name.clone());
    }
    let mut status = DependencyStatus::Known;
    let mut depends_on = BTreeSet::new();
    for name in names {
        match metadata.schema_dependencies(&name, DependencyKind::TypeDefinition) {
            Some(dependencies) => depends_on.extend(dependencies),
            None => status = DependencyStatus::Unknown,
        }
    }
    DerivedDependencies {
        status,
        depends_on: depends_on.into_iter().collect(),
    }
}

/// Dependencies of one route-fragment element: the handler helper, nearby DTO
/// declarations, handler schema seeds, and `$ref` targets recorded in the
/// claimed route task payload.
fn route_element_dependencies(
    element: &FragmentElement,
    metadata: &DependencyMetadata<'_>,
) -> DerivedDependencies {
    let mut status = DependencyStatus::Known;
    let mut depends_on = BTreeSet::new();

    if element.kind == Some(ElementKind::Operation)
        && let Some(handler) = metadata.handler_span
    {
        depends_on.insert(Dependency::from_citation(
            DependencyKind::Helper,
            handler_helper_name(&handler.snippet),
            handler,
        ));
    }

    // Nearby DTO declarations and handler seeds describe the handler as a
    // whole; the payload does not map them to finer pointers, so they are
    // attached to the operation and to elements that carry a `$ref`.
    let carries_context =
        element.kind == Some(ElementKind::Operation) || element.ref_target.is_some();
    if carries_context {
        let mut covered: BTreeSet<String> = BTreeSet::new();
        for (name, span) in metadata.nearby_schema_spans {
            depends_on.insert(Dependency::from_citation(
                DependencyKind::TypeDefinition,
                Some(name.clone()),
                span,
            ));
            covered.insert(name.clone());
        }
        for seed in metadata.schema_seeds {
            if covered.contains(seed) {
                continue;
            }
            match metadata.schema_dependencies(seed, DependencyKind::SchemaRef) {
                Some(dependencies) => depends_on.extend(dependencies),
                None => status = DependencyStatus::Unknown,
            }
        }
        // No seed analysis recorded (legacy payload) or an explicitly
        // incomplete one means the referenced DTO set is not knowable, even
        // when some seeds were found (review M1).
        if metadata.schema_seed_unknown != Some(false) {
            status = DependencyStatus::Unknown;
        }
    }

    if let Some(target) = &element.ref_target {
        let name = target
            .rsplit('/')
            .next()
            .and_then(|token| unescape_token(token).ok())
            .unwrap_or_default();
        match metadata.schema_dependencies(&name, DependencyKind::SchemaRef) {
            Some(dependencies) => depends_on.extend(dependencies),
            None => match metadata.nearby_schema_spans.get(&name) {
                Some(citation) => {
                    depends_on.insert(Dependency::from_citation(
                        DependencyKind::SchemaRef,
                        Some(name),
                        citation,
                    ));
                }
                None => status = DependencyStatus::Unknown,
            },
        }
    }

    // Every other route element (parameter, header, inline field, security)
    // has no per-element metadata mapping: its set is unknown unless we could
    // prove it has no external type dependencies.
    if !carries_context
        && element.ref_target.is_none()
        && element.kind != Some(ElementKind::Security)
    {
        status = DependencyStatus::Unknown;
    }

    DerivedDependencies {
        status,
        depends_on: depends_on.into_iter().collect(),
    }
}

/// Best-effort handler name from its declaration snippet (`async fn NAME(`).
fn handler_helper_name(snippet: &str) -> Option<String> {
    let rest = snippet.split_once("fn ").map(|(_, rest)| rest)?;
    let name: String = rest
        .trim_start()
        .chars()
        .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
        .collect();
    (!name.is_empty()).then_some(name)
}

/// Identifier anchor for a pointer-derived element: the last reference token,
/// walking back over trailing `/items` array markers (including multi-
/// dimensional arrays). A token named `items` directly beneath `properties`,
/// `schemas`, `headers`, `responses`, `parameters`, or `securitySchemes` is a
/// real property/schema/header name, not an array marker.
pub(super) fn anchor_identifier_from_pointer(pointer: &str) -> String {
    const STRUCTURAL_PARENTS: [&str; 6] = [
        "properties",
        "schemas",
        "headers",
        "responses",
        "parameters",
        "securitySchemes",
    ];
    let tokens: Vec<&str> = pointer.split('/').collect();
    let mut index = tokens.len().saturating_sub(1);
    while index > 0
        && tokens.get(index) == Some(&"items")
        && !tokens
            .get(index - 1)
            .is_some_and(|parent| STRUCTURAL_PARENTS.contains(parent))
    {
        index -= 1;
    }
    let raw = tokens.get(index).copied().unwrap_or("");
    unescape_token(raw).unwrap_or_else(|_| raw.to_owned())
}

/// Validate that a stored `verified_fragments` row's metadata agrees with
/// its parsed draft fragment and evidence document before assembly uses it.
pub(super) fn validate_stored_fragment_identity(
    row: &VerifiedFragment,
    fragment: &DraftFragment,
    evidence: &FragmentEvidence,
) -> Result<(), AppError> {
    let invalid = |reason: String| AppError::InvalidStoredFragment {
        task_id: row.task_id.clone(),
        reason,
    };
    let fragment_kind = fragment.kind().as_str();
    if row.kind != fragment_kind {
        return Err(invalid(format!(
            "row kind {:?} does not match fragment kind {fragment_kind:?}",
            row.kind
        )));
    }
    if row.task_id != fragment.task_id() {
        return Err(invalid(format!(
            "row task_id {:?} does not match fragment task_id {:?}",
            row.task_id,
            fragment.task_id()
        )));
    }
    if row.target_key != fragment.target_key() {
        return Err(invalid(format!(
            "row target_key {:?} does not match fragment target_key {:?}",
            row.target_key,
            fragment.target_key()
        )));
    }
    if evidence.task_id != row.task_id {
        return Err(invalid(format!(
            "evidence task_id {:?} does not match row task_id {:?}",
            evidence.task_id, row.task_id
        )));
    }
    if evidence.kind != row.kind {
        return Err(invalid(format!(
            "evidence kind {:?} does not match row kind {:?}",
            evidence.kind, row.kind
        )));
    }
    if evidence.target_key != row.target_key {
        return Err(invalid(format!(
            "evidence target_key {:?} does not match row target_key {:?}",
            evidence.target_key, row.target_key
        )));
    }
    Ok(())
}
