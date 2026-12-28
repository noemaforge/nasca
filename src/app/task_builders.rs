use super::assemble::FragmentEvidence;
use super::payload_types::{
    PayloadError, RequeuePayload, RouteTaskInput, RouteTaskPayload, SchemaIndexEntry,
    SchemaTaskInput, SchemaTaskPayload, TaskSourceSpans,
};
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::adapters::{AdapterProperty, SecurityHint};
use crate::core::discovery::{DiscoverySource, Transport};
use crate::core::fragment::{
    DraftFragment, FragmentError, FragmentKind, SourceKind, is_valid_route_path,
};
use crate::io::pointer::{append_token, schema_pointer, unescape_token};
use crate::io::store::{Store, Task, TaskKind, TaskStatus, VerifiedFragment, timestamp_plus_secs};

/// Typed task payload stored in `tasks.payload_json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskPayload {
    /// Phase 1.5 schema task payload.
    Schema(SchemaTaskPayload),
    /// Phase 2 route task payload.
    Route(RouteTaskPayload),
    /// Requeue task payload (probe mismatch or hygiene finding).
    Requeue(RequeuePayload),
}

impl TaskPayload {
    /// Serialize to the `payload_json` string stored in SQLite.
    pub fn to_json(&self) -> Result<String, PayloadError> {
        serde_json::to_string(self).map_err(PayloadError::from)
    }

    /// Parse a stored `payload_json` string.
    pub fn from_json(json: &str) -> Result<Self, PayloadError> {
        serde_json::from_str(json).map_err(PayloadError::from)
    }

    /// Task kind represented by this payload.
    #[must_use]
    pub const fn kind(&self) -> TaskKind {
        match self {
            Self::Schema(_) => TaskKind::Schema,
            Self::Route(_) => TaskKind::Route,
            Self::Requeue(_) => TaskKind::Requeue,
        }
    }

    /// Owning task id.
    #[must_use]
    pub fn task_id(&self) -> &str {
        match self {
            Self::Schema(payload) => &payload.task_id,
            Self::Route(payload) => &payload.task_id,
            Self::Requeue(payload) => &payload.task_id,
        }
    }

    /// Self-contained source spans.
    #[must_use]
    pub const fn source_spans(&self) -> &TaskSourceSpans {
        match self {
            Self::Schema(payload) => &payload.source_spans,
            Self::Route(payload) => &payload.source_spans,
            Self::Requeue(payload) => &payload.source_spans,
        }
    }

    /// Verified component schema index.
    #[must_use]
    pub fn schema_index(&self) -> &[SchemaIndexEntry] {
        match self {
            Self::Schema(payload) => &payload.schema_index,
            Self::Route(payload) => &payload.schema_index,
            Self::Requeue(payload) => &payload.schema_index,
        }
    }
}

/// Uniform `next` payload returned for a claimed task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimPayload {
    /// Claimed task id.
    pub task_id: String,
    /// Task kind.
    pub kind: TaskKind,
    /// Canonical target key (schema name or `METHOD /path`).
    pub target_key: String,
    /// Route transport, when applicable.
    pub transport: Option<Transport>,
    /// Discovery source, when known.
    pub discovery_source: Option<DiscoverySource>,
    /// Draft source kind (`llm_draft` vs `deterministic_static`) from the
    /// task payload, when the task carries one (schema tasks do; route and
    /// requeue tasks do not).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_kind: Option<SourceKind>,
    /// Lease/claim id under which the task was claimed.
    pub claim_id: String,
    /// Timestamp at which the task lease was granted, when claimed from the
    /// store (`YYYY-MM-DDTHH:MM:SSZ`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed_at: Option<String>,
    /// Lease duration in seconds, populated by [`App::next`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_ttl_secs: Option<i64>,
    /// Timestamp at which the lease expires (`claimed_at + lease_ttl_secs`,
    /// fixed-width ISO-8601 UTC), populated by [`App::next`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_expires_at: Option<String>,
    /// Discovery-time auth hint carried by route payloads, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security: Option<SecurityHint>,
    /// Framework operation/view name carried by route payloads, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_name: Option<String>,
    /// Regex/converter constraints recorded while normalizing route path
    /// parameters (for example `id -> \d+`), when known.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub path_constraints: BTreeMap<String, String>,
    /// Requeue evidence (reason, status, response, pointer/element details,
    /// canonical ids, source kind, hygiene finding) carried by `requeue`
    /// payloads, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requeue: Option<RequeuePayload>,
    /// Owning canonical fragment task id surfaced from a `requeue` payload
    /// (`route:...` or `schema:...`), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_task_id: Option<String>,
    /// Kind of the owning canonical task (`"route"` or `"schema"`) surfaced
    /// from a `requeue` payload, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_kind: Option<String>,
    /// Self-contained route/handler/schema source spans.
    pub source_spans: TaskSourceSpans,
    /// Verified component schema index available for `$ref` resolution.
    pub schema_index: Vec<SchemaIndexEntry>,
}

impl ClaimPayload {
    /// Serialize to JSON for CLI/MCP output.
    pub fn to_json(&self) -> Result<String, PayloadError> {
        serde_json::to_string(self).map_err(PayloadError::from)
    }

    /// Build the claim payload for `task`, using the schema index stored in
    /// its payload.
    pub fn from_task(task: &Task, claim_id: impl Into<String>) -> Result<Self, PayloadError> {
        build_claim_payload(task, claim_id)
    }
}

fn validate_schema_index(schema_index: &[SchemaIndexEntry]) -> Result<(), FragmentError> {
    for (index, entry) in schema_index.iter().enumerate() {
        if entry.name.trim().is_empty() {
            return Err(FragmentError::MissingField {
                field: format!("schema_index[{index}].name"),
            });
        }
        if let Some(citation) = &entry.citation {
            citation.validate_at(&format!("schema_index[{index}].citation"))?;
        }
    }
    Ok(())
}

fn validate_property_metadata(
    property_metadata: &BTreeMap<String, AdapterProperty>,
) -> Result<(), FragmentError> {
    for (wire_name, property) in property_metadata {
        if wire_name.trim().is_empty() {
            return Err(FragmentError::MissingField {
                field: "property_metadata key".to_owned(),
            });
        }
        if property.wire_name.trim().is_empty() {
            return Err(FragmentError::MissingField {
                field: format!("property_metadata.{wire_name}.wire_name"),
            });
        }
        if property.wire_name != *wire_name {
            return Err(FragmentError::MissingField {
                field: format!(
                    "property_metadata key {wire_name:?} must equal wire_name {:?}",
                    property.wire_name
                ),
            });
        }
        if property.rust_name.trim().is_empty() {
            return Err(FragmentError::MissingField {
                field: format!("property_metadata.{wire_name}.rust_name"),
            });
        }
        if property
            .type_name
            .as_deref()
            .is_some_and(|type_name| type_name.trim().is_empty())
        {
            return Err(FragmentError::MissingField {
                field: format!("property_metadata.{wire_name}.type_name"),
            });
        }
    }
    Ok(())
}

/// Build a Phase 1.5 schema task with a self-contained payload.
pub fn build_schema_task(
    input: &SchemaTaskInput,
    schema_index: &[SchemaIndexEntry],
) -> Result<Task, PayloadError> {
    build_schema_task_with_exclusion(input, schema_index, None)
}

/// Build a Phase 1.5 schema task, optionally parked as `excluded` with a
/// stable exclusion reason in its schema payload.
pub(super) fn build_schema_task_with_exclusion(
    input: &SchemaTaskInput,
    schema_index: &[SchemaIndexEntry],
    excluded_reason: Option<&str>,
) -> Result<Task, PayloadError> {
    if input.name.trim().is_empty() {
        return Err(FragmentError::MissingField {
            field: "schema name".to_owned(),
        }
        .into());
    }
    input.declaration_span.validate_at("declaration_span")?;
    for (name, span) in &input.property_spans {
        span.validate_at(&format!("property_spans.{name}"))?;
    }
    validate_property_metadata(&input.property_metadata)?;
    for value in &input.enum_values {
        value
            .citation
            .validate_at(&format!("enum_values.{}", value.name))?;
    }
    validate_schema_index(schema_index)?;
    let task_id = format!("schema:{}", input.name);
    let payload = TaskPayload::Schema(SchemaTaskPayload {
        task_id: task_id.clone(),
        schema_name: input.name.clone(),
        source_kind: input.source_kind,
        discovery_source: input.discovery_source,
        source_spans: TaskSourceSpans::for_schema(
            input.declaration_span.clone(),
            input.property_spans.clone(),
        )
        .with_property_metadata(input.property_metadata.clone())
        .with_enum_values(input.enum_values.clone()),
        schema_index: schema_index.to_vec(),
        excluded_reason: excluded_reason.map(str::to_owned),
    });
    let payload_json = payload.to_json()?;
    let mut task = Task::pending(task_id, TaskKind::Schema, input.name.clone());
    task.discovery_source = Some(input.discovery_source.as_str().to_owned());
    task.payload_json = Some(payload_json);
    if excluded_reason.is_some() {
        task.status = TaskStatus::Excluded;
    }
    Ok(task)
}

/// Build a Phase 2 route task with a self-contained payload.
pub fn build_route_task(
    input: &RouteTaskInput,
    schema_index: &[SchemaIndexEntry],
) -> Result<Task, PayloadError> {
    if !is_valid_route_path(&input.path) {
        return Err(FragmentError::InvalidPath {
            path: input.path.clone(),
        }
        .into());
    }
    input.operation_citation.validate_at("operation_citation")?;
    if let Some(handler_citation) = &input.handler_citation {
        handler_citation.validate_at("handler_citation")?;
    }
    for (name, span) in &input.nearby_schema_spans {
        span.validate_at(&format!("nearby_schema_spans.{name}"))?;
    }
    validate_schema_index(schema_index)?;
    let target_key = format!("{} {}", input.method.as_str(), input.path);
    let task_id = format!("route:{target_key}");
    let payload = TaskPayload::Route(RouteTaskPayload {
        task_id: task_id.clone(),
        method: input.method,
        path: input.path.clone(),
        transport: input.transport,
        discovery_source: input.discovery_source,
        source_spans: TaskSourceSpans::for_route(
            input.operation_citation.clone(),
            input.handler_citation.clone(),
            input.nearby_schema_spans.clone(),
        ),
        schema_index: schema_index.to_vec(),
        security: input.security,
        view_name: input.view_name.clone(),
        path_constraints: input.path_constraints.clone(),
        schema_seeds: input.schema_seeds.clone(),
        schema_seed_unknown: input.schema_seed_unknown,
        excluded_reason: None,
    });
    let payload_json = payload.to_json()?;
    let mut task = Task::pending(task_id, TaskKind::Route, target_key);
    task.transport = Some(input.transport.as_str().to_owned());
    task.discovery_source = Some(input.discovery_source.as_str().to_owned());
    task.payload_json = Some(payload_json);
    Ok(task)
}

/// Build all Phase 1.5 schema tasks in input order.
pub fn build_schema_tasks(
    inputs: &[SchemaTaskInput],
    schema_index: &[SchemaIndexEntry],
) -> Result<Vec<Task>, PayloadError> {
    inputs
        .iter()
        .map(|input| build_schema_task(input, schema_index))
        .collect()
}

/// Build all Phase 2 route tasks in input order.
pub fn build_route_tasks(
    inputs: &[RouteTaskInput],
    schema_index: &[SchemaIndexEntry],
) -> Result<Vec<Task>, PayloadError> {
    inputs
        .iter()
        .map(|input| build_route_task(input, schema_index))
        .collect()
}

/// Enqueue discovered tasks, always writing schema tasks before route tasks.
///
/// This gives `next` a deterministic schema-first priority: unfiltered claims
/// follow `rowid` insertion order (schema first), and callers can additionally
/// claim with `Some(TaskKind::Schema)` before `Some(TaskKind::Route)` using the
/// store's kind filter.
pub fn enqueue_discovery_tasks(
    store: &mut Store,
    schema_inputs: &[SchemaTaskInput],
    route_inputs: &[RouteTaskInput],
    schema_index: &[SchemaIndexEntry],
) -> Result<Vec<Task>, PayloadError> {
    let mut ordered = build_schema_tasks(schema_inputs, schema_index)?;
    ordered.extend(build_route_tasks(route_inputs, schema_index)?);
    store.with_transaction(|tx| {
        for task in &ordered {
            tx.enqueue_task(task)?;
        }
        Ok(())
    })?;
    Ok(ordered)
}

/// Build the `next` claim payload for a claimed task.
///
/// Uses the verified schema index stored in the task's `payload_json`.
pub fn build_claim_payload(
    task: &Task,
    claim_id: impl Into<String>,
) -> Result<ClaimPayload, PayloadError> {
    build_claim_payload_with_schema_index(task, claim_id, None)
}

/// Build the `next` claim payload, optionally overriding the stored schema
/// index with a freshly computed verified index at claim time.
pub fn build_claim_payload_with_schema_index(
    task: &Task,
    claim_id: impl Into<String>,
    schema_index: Option<&[SchemaIndexEntry]>,
) -> Result<ClaimPayload, PayloadError> {
    let transport = match task.transport.as_deref() {
        Some(value) => {
            Some(
                Transport::parse(value).map_err(|_| PayloadError::InvalidTransport {
                    value: value.to_owned(),
                })?,
            )
        }
        None => None,
    };
    let discovery_source = match task.discovery_source.as_deref() {
        Some(value) => Some(DiscoverySource::parse(value).map_err(|_| {
            PayloadError::InvalidDiscoverySource {
                value: value.to_owned(),
            }
        })?),
        None => None,
    };
    // A requeue task created before payload passthrough carries no
    // `payload_json`; it claims with empty spans and no schema index.
    let payload = match (&task.kind, task.payload_json.as_deref()) {
        (_, Some(raw)) => Some(TaskPayload::from_json(raw)?),
        (TaskKind::Requeue, None) => None,
        (_, None) => {
            return Err(PayloadError::MissingPayload {
                task_id: task.id.clone(),
            });
        }
    };
    if let Some(payload) = &payload {
        let found = payload.kind();
        if found != task.kind {
            return Err(PayloadError::PayloadKindMismatch {
                task_id: task.id.clone(),
                expected: task.kind,
                found,
            });
        }
        if payload.task_id() != task.id {
            return Err(PayloadError::InvalidPayload {
                task_id: task.id.clone(),
                reason: format!(
                    "payload task_id {:?} does not match task id {:?}",
                    payload.task_id(),
                    task.id
                ),
            });
        }
        match payload {
            TaskPayload::Route(route) => {
                let expected_target = format!("{} {}", route.method.as_str(), route.path);
                if task.target_key != expected_target {
                    return Err(PayloadError::InvalidPayload {
                        task_id: task.id.clone(),
                        reason: format!(
                            "route target_key {:?} does not match payload {expected_target:?}",
                            task.target_key
                        ),
                    });
                }
                if task.transport.as_deref() != Some(route.transport.as_str()) {
                    return Err(PayloadError::InvalidPayload {
                        task_id: task.id.clone(),
                        reason: format!(
                            "route transport {:?} does not match payload transport {:?}",
                            task.transport,
                            route.transport.as_str()
                        ),
                    });
                }
            }
            TaskPayload::Requeue(requeue) => {
                if requeue.target_key != task.target_key {
                    return Err(PayloadError::InvalidPayload {
                        task_id: task.id.clone(),
                        reason: format!(
                            "requeue target_key {:?} does not match task row {:?}",
                            requeue.target_key, task.target_key
                        ),
                    });
                }
            }
            TaskPayload::Schema(schema) => {
                if task.target_key != schema.schema_name {
                    return Err(PayloadError::InvalidPayload {
                        task_id: task.id.clone(),
                        reason: format!(
                            "schema target_key {:?} does not match payload schema_name {:?}",
                            task.target_key, schema.schema_name
                        ),
                    });
                }
            }
        }
    }
    let (source_spans, stored_index, source_kind, security, view_name, path_constraints, requeue) =
        match &payload {
            Some(TaskPayload::Schema(schema)) => (
                schema.source_spans.clone(),
                schema.schema_index.clone(),
                Some(schema.source_kind),
                None,
                None,
                BTreeMap::new(),
                None,
            ),
            Some(TaskPayload::Route(route)) => (
                route.source_spans.clone(),
                route.schema_index.clone(),
                None,
                route.security,
                route.view_name.clone(),
                route.path_constraints.clone(),
                None,
            ),
            Some(TaskPayload::Requeue(payload)) => (
                payload.source_spans.clone(),
                payload.schema_index.clone(),
                payload.source_kind,
                None,
                None,
                BTreeMap::new(),
                Some(payload.clone()),
            ),
            None => (
                TaskSourceSpans::default(),
                Vec::new(),
                None,
                None,
                None,
                BTreeMap::new(),
                None,
            ),
        };
    let canonical_task_id = requeue
        .as_ref()
        .and_then(|payload| payload.canonical_task_id.clone());
    let canonical_kind = requeue
        .as_ref()
        .and_then(|payload| payload.canonical_kind.clone());
    let schema_index = schema_index
        .map(|index| index.to_vec())
        .unwrap_or(stored_index);
    Ok(ClaimPayload {
        task_id: task.id.clone(),
        kind: task.kind,
        target_key: task.target_key.clone(),
        transport,
        discovery_source,
        source_kind,
        claim_id: claim_id.into(),
        claimed_at: task.claimed_at.clone(),
        lease_ttl_secs: None,
        lease_expires_at: task
            .claimed_at
            .as_deref()
            .and_then(|claimed_at| timestamp_plus_secs(claimed_at, task.lease_secs)),
        security,
        view_name,
        path_constraints,
        requeue,
        canonical_task_id,
        canonical_kind,
        source_spans,
        schema_index,
    })
}

/// Build the verified `$ref` schema index from stored verified schema
/// fragments, sorted by schema name.
///
/// Only schemas whose declaration pointer (`/components/schemas/<name>`) was
/// kept by the citation gate are advertised; a row whose schema declaration
/// was dropped (or whose `evidence_json` cannot be parsed) is omitted so no
/// route or schema is invited to `$ref` a schema that will not be emitted.
#[must_use]
pub fn schema_index_from_verified_fragments(
    fragments: &[VerifiedFragment],
) -> Vec<SchemaIndexEntry> {
    let mut entries = Vec::new();
    for fragment in fragments {
        if FragmentKind::parse(&fragment.kind) != Ok(FragmentKind::Schema) {
            continue;
        }
        let Ok(evidence) = serde_json::from_str::<FragmentEvidence>(&fragment.evidence_json) else {
            continue;
        };
        let parsed_schema = match serde_json::from_str::<DraftFragment>(&fragment.fragment_json) {
            Ok(DraftFragment::Schema(schema)) => Some(schema),
            _ => None,
        };
        let name = parsed_schema
            .as_ref()
            .map_or_else(|| fragment.target_key.clone(), |schema| schema.name.clone());
        let declaration_pointer = schema_pointer(&name);
        if !evidence
            .kept
            .iter()
            .any(|kept| kept.pointer == declaration_pointer)
        {
            continue;
        }
        let mut entry = SchemaIndexEntry::new(fragment.target_key.clone())
            .with_task_id(fragment.task_id.clone());
        entry.name = name;
        if let Some(schema) = parsed_schema {
            entry.citation = Some(schema.citation);
            entry.source_kind = Some(schema.source_kind);
        }
        // Kept property spans become member dependencies: a field-only change
        // in a shared DTO is visible even when the declaration citation is
        // header-only (issue #103, review L10).
        let properties_prefix = append_token(&schema_pointer(&entry.name), "properties");
        for kept in &evidence.kept {
            let Some(rest) = kept.pointer.strip_prefix(&properties_prefix) else {
                continue;
            };
            let Some(token) = rest.strip_prefix('/') else {
                continue;
            };
            let Some(wire) = token.split('/').next() else {
                continue;
            };
            let Ok(property) = unescape_token(wire) else {
                continue;
            };
            if property.is_empty() {
                continue;
            }
            if let Some(citation) = &kept.citation {
                entry
                    .property_citations
                    .entry(property)
                    .or_insert_with(|| citation.clone());
            }
        }
        entries.push(entry);
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    entries.dedup_by(|a, b| a.name == b.name);
    entries
}

/// Build a [`VerifiedFragment`] row from a verified draft fragment.
///
/// Computes the typed kind spelling ([`FragmentKind::as_str`]), the canonical
/// target key ([`DraftFragment::target_key`]), the fragment JSON, and records
/// `kept_element_count`, so T4.3 does not hand-roll the row. The store keeps
/// `VerifiedFragment::kind` as text; rows read back are interpreted through
/// [`FragmentKind::parse`].
pub fn verified_fragment_from_draft(
    fragment: &DraftFragment,
    evidence_json: impl Into<String>,
    kept_element_count: usize,
    updated_at: impl Into<String>,
) -> Result<VerifiedFragment, PayloadError> {
    let updated_at = updated_at.into();
    let verified_at = updated_at.clone();
    verified_fragment_from_draft_with_provenance(
        fragment,
        evidence_json,
        kept_element_count,
        updated_at,
        String::new(),
        String::new(),
        verified_at,
    )
}

/// Build a [`VerifiedFragment`] row including verification provenance.
#[allow(clippy::too_many_arguments)]
pub fn verified_fragment_from_draft_with_provenance(
    fragment: &DraftFragment,
    evidence_json: impl Into<String>,
    kept_element_count: usize,
    updated_at: impl Into<String>,
    verified_commit: impl Into<String>,
    nasca_version: impl Into<String>,
    verified_at: impl Into<String>,
) -> Result<VerifiedFragment, PayloadError> {
    Ok(VerifiedFragment {
        task_id: fragment.task_id().to_owned(),
        kind: fragment.kind().as_str().to_owned(),
        target_key: fragment.target_key(),
        fragment_json: serde_json::to_string(fragment)?,
        evidence_json: evidence_json.into(),
        kept_element_count,
        updated_at: updated_at.into(),
        verified_commit: verified_commit.into(),
        nasca_version: nasca_version.into(),
        verified_at: verified_at.into(),
    })
}
