//! Shared service layer backing both the CLI and the stdio MCP server.
//!
//! See `docs/implementation.md`, sections 2 and 7.
//!
//! # Task payloads
//!
//! Discovery enqueues Phase 1.5 schema tasks before Phase 2 route tasks. The
//! `tasks` table preserves insertion order (`rowid`) and `Store::claim_batch`
//! orders by `rowid`; writing schema tasks first means an unfiltered claim
//! sees schema tasks before route tasks, and `next` can additionally claim
//! with `Some(TaskKind::Schema)` before falling back to
//! `Some(TaskKind::Route)` for strict kind priority.
//!
//! Each task's `payload_json` is a typed [`TaskPayload`] carrying
//! self-contained source spans (file, line range, snippet), handler/route
//! citation context, nearby struct/schema spans, and the verified `$ref`
//! schema index. [`build_claim_payload`] turns a claimed [`Task`] into the
//! uniform [`ClaimPayload`] returned by `next`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::adapters::fallback::{self, RegisterRouteError, RegisterRouteRequest};
use crate::adapters::glob::MAX_BRACE_EXPANSIONS;
use crate::adapters::{
    AdapterError, AdapterProperty, AdapterRegistry, AdapterSchema, CombinedAnchorRules,
    GlobPattern, RegistryDiscovery, SecurityHint, route_key,
};
use crate::core::citation::DropReason;
use crate::core::discovery::{Candidate, DiscoverySource, Method, Transport, merge_discovered};
use crate::core::evidence::{ElementKind, Evidence};
use crate::core::fragment::{
    Citation, DraftFragment, FragmentError, FragmentKind, PropertyDraft, RouteFragment,
    SchemaFragment, SourceKind, is_valid_route_path,
};
use crate::io::citation_reader::{
    AnchorRules, AnchorTarget, CitationError, CitationReader, DroppedElement, ElementRequest,
    ElementResult, VerifiedElement,
};
use crate::io::openapi_emit::{EmitError, EmitInput, PointerEvidence, SecurityScheme, emit};
use crate::io::pointer::{
    FragmentElement, append_token, flatten_fragment, route_pointer, schema_pointer, unescape_token,
};
use crate::io::probe_runner::{
    BaseUrlPolicy, EvidenceUpdate, ExistingEvidence, ProbeError, ProbePlan, ProbeRequeue,
    ProbeRunError, ProbeRunner, ProbeTarget, RunOptions, StepSummary, reconcile_run,
    validate_base_url,
};
use crate::io::store::{
    DEFAULT_LEASE_TTL_SECS, DropRecord, Meta, ProbeRun, Store, StoreError, StoreTx, Task, TaskKind,
    TaskStatus, VerifiedFragment, format_timestamp, unix_now,
};
pub use crate::io::vimanam::{HygieneFinding, VimanamOptions};
use crate::io::vimanam::{VimanamError, VimanamRunner, VimanamStatus, derive_hygiene_findings};

impl Serialize for TaskStatus {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for TaskStatus {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(serde::de::Error::custom)
    }
}

impl Serialize for TaskKind {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for TaskKind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(serde::de::Error::custom)
    }
}

/// Self-contained source excerpt carried in task and claim payloads.
///
/// Same JSON shape as a `DraftFragment` [`Citation`]: `file`, `start_line`,
/// `end_line`, `snippet`.
pub type SourceSpan = Citation;

/// Task kinds in `next` claim-priority order: schema tasks before route tasks
/// before requeue tasks.
pub const CLAIM_PRIORITY_KINDS: [TaskKind; 3] =
    [TaskKind::Schema, TaskKind::Route, TaskKind::Requeue];

/// Error returned by payload construction and claim-payload assembly.
#[derive(Debug)]
pub enum PayloadError {
    /// State store error while enqueuing tasks.
    Store(StoreError),
    /// JSON serialization/deserialization error.
    Json(serde_json::Error),
    /// Contract validation error in a task input.
    Fragment(FragmentError),
    /// A schema/route task has no `payload_json`.
    MissingPayload {
        /// Task id whose payload is missing.
        task_id: String,
    },
    /// A task's payload variant disagrees with the task's `kind` column.
    PayloadKindMismatch {
        /// Task id.
        task_id: String,
        /// Kind recorded on the task row.
        expected: TaskKind,
        /// Kind recorded inside the payload.
        found: TaskKind,
    },
    /// A stored `transport` string is not a known transport.
    InvalidTransport {
        /// The rejected spelling.
        value: String,
    },
    /// A stored `discovery_source` string is not a known discovery source.
    InvalidDiscoverySource {
        /// The rejected spelling.
        value: String,
    },
    /// A stored payload disagrees with the task row.
    InvalidPayload {
        /// Task id.
        task_id: String,
        /// Human-readable reason.
        reason: String,
    },
}

impl fmt::Display for PayloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(err) => write!(f, "store error: {err}"),
            Self::Json(err) => write!(f, "payload JSON error: {err}"),
            Self::Fragment(err) => write!(f, "fragment error: {err}"),
            Self::MissingPayload { task_id } => {
                write!(f, "task {task_id:?} has no payload_json")
            }
            Self::PayloadKindMismatch {
                task_id,
                expected,
                found,
            } => write!(
                f,
                "task {task_id:?} is kind {expected} but payload is kind {found}"
            ),
            Self::InvalidTransport { value } => write!(f, "invalid transport {value:?}"),
            Self::InvalidDiscoverySource { value } => {
                write!(f, "invalid discovery_source {value:?}")
            }
            Self::InvalidPayload { task_id, reason } => {
                write!(f, "invalid payload for task {task_id:?}: {reason}")
            }
        }
    }
}

impl std::error::Error for PayloadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Store(err) => Some(err),
            Self::Json(err) => Some(err),
            Self::Fragment(err) => Some(err),
            Self::MissingPayload { .. }
            | Self::PayloadKindMismatch { .. }
            | Self::InvalidTransport { .. }
            | Self::InvalidDiscoverySource { .. }
            | Self::InvalidPayload { .. } => None,
        }
    }
}

impl From<StoreError> for PayloadError {
    fn from(err: StoreError) -> Self {
        Self::Store(err)
    }
}

impl From<serde_json::Error> for PayloadError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

impl From<FragmentError> for PayloadError {
    fn from(err: FragmentError) -> Self {
        Self::Fragment(err)
    }
}

/// One verified component schema available for `$ref` resolution in `next`
/// payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaIndexEntry {
    /// Component schema name (e.g. `RunSummary`).
    pub name: String,
    /// Verified schema task id, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// Declaration citation/span of the schema, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<SourceSpan>,
    /// Source kind of the verified schema fragment, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_kind: Option<SourceKind>,
}

impl SchemaIndexEntry {
    /// Build a minimal index entry for `name`.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            task_id: None,
            citation: None,
            source_kind: None,
        }
    }

    /// Attach the verified schema task id.
    #[must_use]
    pub fn with_task_id(mut self, task_id: impl Into<String>) -> Self {
        self.task_id = Some(task_id.into());
        self
    }

    /// Attach the schema declaration citation/span.
    #[must_use]
    pub fn with_citation(mut self, citation: SourceSpan) -> Self {
        self.citation = Some(citation);
        self
    }

    /// Attach the verified schema source kind.
    #[must_use]
    pub fn with_source_kind(mut self, source_kind: SourceKind) -> Self {
        self.source_kind = Some(source_kind);
        self
    }
}

/// Discovery input for one Phase 1.5 schema task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaTaskInput {
    /// Component schema name.
    pub name: String,
    /// Whether the adapter derived the schema deterministically or an LLM
    /// drafted it.
    pub source_kind: SourceKind,
    /// Where the schema was discovered.
    pub discovery_source: DiscoverySource,
    /// Declaration source span.
    pub declaration_span: SourceSpan,
    /// Property source spans keyed by property name.
    pub property_spans: BTreeMap<String, SourceSpan>,
    /// Typed property metadata keyed by effective wire/OpenAPI property name.
    /// Defaults to an empty map; older payloads without it still parse.
    pub property_metadata: BTreeMap<String, AdapterProperty>,
}

impl SchemaTaskInput {
    /// Construct a schema task input with no property spans or metadata yet.
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        source_kind: SourceKind,
        declaration_span: SourceSpan,
    ) -> Self {
        Self {
            name: name.into(),
            source_kind,
            discovery_source: DiscoverySource::AdapterStatic,
            declaration_span,
            property_spans: BTreeMap::new(),
            property_metadata: BTreeMap::new(),
        }
    }

    /// Override the discovery source.
    #[must_use]
    pub fn with_discovery_source(mut self, discovery_source: DiscoverySource) -> Self {
        self.discovery_source = discovery_source;
        self
    }

    /// Attach one property source span.
    #[must_use]
    pub fn with_property_span(mut self, name: impl Into<String>, span: SourceSpan) -> Self {
        self.property_spans.insert(name.into(), span);
        self
    }

    /// Attach one property's typed metadata, keyed by effective wire name.
    #[must_use]
    pub fn with_property_metadata(
        mut self,
        wire_name: impl Into<String>,
        metadata: AdapterProperty,
    ) -> Self {
        self.property_metadata.insert(wire_name.into(), metadata);
        self
    }
}

/// Discovery input for one Phase 2 route task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteTaskInput {
    /// HTTP method.
    pub method: Method,
    /// Canonical route path.
    pub path: String,
    /// How the route is served.
    pub transport: Transport,
    /// Where the route was discovered.
    pub discovery_source: DiscoverySource,
    /// Router declaration citation.
    pub operation_citation: SourceSpan,
    /// Optional handler declaration citation. Route sources that cannot
    /// anchor a handler span (for example `register-route` fallback routes)
    /// leave this `None`; a handler span is never fabricated.
    pub handler_citation: Option<SourceSpan>,
    /// Nearby struct/schema declaration spans keyed by schema name.
    pub nearby_schema_spans: BTreeMap<String, SourceSpan>,
    /// Discovery-time auth hint observed in source, when known.
    pub security: Option<SecurityHint>,
    /// Framework operation/view name declared in source, when known.
    pub view_name: Option<String>,
}

impl RouteTaskInput {
    /// Construct a route task input with no nearby schema spans yet.
    #[must_use]
    pub fn new(
        method: Method,
        path: impl Into<String>,
        transport: Transport,
        discovery_source: DiscoverySource,
        operation_citation: SourceSpan,
        handler_citation: Option<SourceSpan>,
    ) -> Self {
        Self {
            method,
            path: path.into(),
            transport,
            discovery_source,
            operation_citation,
            handler_citation,
            nearby_schema_spans: BTreeMap::new(),
            security: None,
            view_name: None,
        }
    }

    /// Attach one nearby struct/schema declaration span.
    #[must_use]
    pub fn with_nearby_schema_span(mut self, name: impl Into<String>, span: SourceSpan) -> Self {
        self.nearby_schema_spans.insert(name.into(), span);
        self
    }

    /// Attach a discovery-time auth hint.
    #[must_use]
    pub fn with_security_hint(mut self, hint: SecurityHint) -> Self {
        self.security = Some(hint);
        self
    }

    /// Attach the framework operation/view name declared in source.
    #[must_use]
    pub fn with_view_name(mut self, name: impl Into<String>) -> Self {
        self.view_name = Some(name.into());
        self
    }
}

/// Self-contained source spans carried by task and claim payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TaskSourceSpans {
    /// Route declaration span (route tasks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_span: Option<SourceSpan>,
    /// Handler declaration span (route tasks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handler_span: Option<SourceSpan>,
    /// Schema declaration span (schema tasks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declaration_span: Option<SourceSpan>,
    /// Property/field source spans keyed by field name (schema tasks).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub property_spans: BTreeMap<String, SourceSpan>,
    /// Typed property metadata keyed by effective wire/OpenAPI property name
    /// (schema tasks). Optional for backward compatibility with older rows.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub property_metadata: BTreeMap<String, AdapterProperty>,
    /// Nearby struct/schema declaration spans keyed by schema name (route
    /// tasks).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub nearby_schema_spans: BTreeMap<String, SourceSpan>,
}

impl TaskSourceSpans {
    /// Source spans for a schema task.
    #[must_use]
    pub fn for_schema(
        declaration_span: SourceSpan,
        property_spans: BTreeMap<String, SourceSpan>,
    ) -> Self {
        Self {
            route_span: None,
            handler_span: None,
            declaration_span: Some(declaration_span),
            property_spans,
            property_metadata: BTreeMap::new(),
            nearby_schema_spans: BTreeMap::new(),
        }
    }

    /// Attach typed schema property metadata keyed by wire name.
    #[must_use]
    pub fn with_property_metadata(mut self, metadata: BTreeMap<String, AdapterProperty>) -> Self {
        self.property_metadata = metadata;
        self
    }

    /// Source spans for a route task; `handler_span` is optional because some
    /// route sources (fallback registrations) have no handler citation.
    #[must_use]
    pub fn for_route(
        route_span: SourceSpan,
        handler_span: Option<SourceSpan>,
        nearby_schema_spans: BTreeMap<String, SourceSpan>,
    ) -> Self {
        Self {
            route_span: Some(route_span),
            handler_span,
            declaration_span: None,
            property_spans: BTreeMap::new(),
            property_metadata: BTreeMap::new(),
            nearby_schema_spans,
        }
    }

    /// Whether no span of any kind is present.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.route_span.is_none()
            && self.handler_span.is_none()
            && self.declaration_span.is_none()
            && self.property_spans.is_empty()
            && self.property_metadata.is_empty()
            && self.nearby_schema_spans.is_empty()
    }
}

/// `payload_json` for a Phase 1.5 schema task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaTaskPayload {
    /// Owning task id.
    pub task_id: String,
    /// Component schema name.
    pub schema_name: String,
    /// Whether the schema is deterministic static or an LLM draft.
    pub source_kind: SourceKind,
    /// Where the schema was discovered.
    pub discovery_source: DiscoverySource,
    /// Self-contained declaration and property spans.
    pub source_spans: TaskSourceSpans,
    /// Verified component schemas available for `$ref` resolution.
    pub schema_index: Vec<SchemaIndexEntry>,
}

/// `payload_json` for a Phase 2 route task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteTaskPayload {
    /// Owning task id.
    pub task_id: String,
    /// HTTP method.
    pub method: Method,
    /// Canonical route path.
    pub path: String,
    /// How the route is served.
    pub transport: Transport,
    /// Where the route was discovered.
    pub discovery_source: DiscoverySource,
    /// Self-contained route, handler, and nearby schema spans.
    pub source_spans: TaskSourceSpans,
    /// Verified component schemas available for `$ref` resolution.
    pub schema_index: Vec<SchemaIndexEntry>,
    /// Discovery-time auth hint observed in source, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security: Option<SecurityHint>,
    /// Framework operation/view name declared in source, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_name: Option<String>,
}

/// `payload_json` for a `requeue` task (probe mismatch or hygiene finding).
///
/// Serde shape (extensible: new optional fields may be added without breaking
/// older rows; optional fields are omitted rather than serialized as null):
///
/// ```json
/// {
///   "kind": "requeue",
///   "task_id": "requeue:POST /api/runs",
///   "target_key": "POST /api/runs",
///   "reason": "unexpectedStatus",
///   "http_status": 418,
///   "response_json": "{\"error\":\"teapot\"}",
///   "hygiene_finding": "missing-operation-description"
/// }
/// ```
///
/// - `task_id` and `target_key` mirror the `tasks` row.
/// - `reason` is a stable machine-readable classification (`unexpectedStatus`,
///   `typeMismatch`, `missingRequired`, `undocumentedField`, or a hygiene
///   finding code).
/// - `http_status` + `response_json` carry live-probe mismatch evidence (T5.3);
///   `response_json` is sanitized response JSON, never a secret.
/// - `pointer`, `element_kind`, `expected`, and `observed` carry the exact
///   probe-mismatch element details from
///   [`crate::io::probe_runner::ProbeRequeue`].
/// - `canonical_task_id` and `canonical_kind` identify the owning canonical
///   `route:...`/`schema:...` task (`"route"` or `"schema"`), so a requeue
///   claim can be mapped back to the fragment task the corrected submission
///   answers. `source_kind` carries the canonical schema task's draft source
///   kind when known (schema requeues only).
/// - `hygiene_finding` carries the vimanam Contract v2 finding code (T5.5).
/// - All probe fields are optional with serde defaults and are omitted from
///   JSON when absent, so rows written before T5.4 stay backward-compatible.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequeuePayload {
    /// Owning task id.
    pub task_id: String,
    /// Canonical target key (`METHOD /path` or schema name).
    pub target_key: String,
    /// Stable machine-readable reason the task was requeued.
    pub reason: String,
    /// Observed HTTP status for a probe mismatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    /// Sanitized response JSON for a probe mismatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_json: Option<String>,
    /// Canonical RFC 6901 pointer of the mismatching element, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
    /// Stable model spelling of the mismatching element kind, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_kind: Option<String>,
    /// What the draft expected, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    /// What the live response showed, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<String>,
    /// Owning canonical fragment task id (`route:...` or `schema:...`), when
    /// known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_task_id: Option<String>,
    /// Kind of the owning canonical task (`"route"` or `"schema"`), when
    /// known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_kind: Option<String>,
    /// Draft source kind of the owning canonical schema task, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_kind: Option<SourceKind>,
    /// vimanam Contract v2 hygiene finding code, when requeued by `check`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hygiene_finding: Option<String>,
    /// Source spans for the requeued target, when known (omitted when empty).
    #[serde(default, skip_serializing_if = "TaskSourceSpans::is_empty")]
    pub source_spans: TaskSourceSpans,
    /// Verified component schema index at requeue time (omitted when empty).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schema_index: Vec<SchemaIndexEntry>,
}

impl RequeuePayload {
    /// Construct a minimal requeue payload with no optional evidence.
    #[must_use]
    pub fn new(
        task_id: impl Into<String>,
        target_key: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            task_id: task_id.into(),
            target_key: target_key.into(),
            reason: reason.into(),
            http_status: None,
            response_json: None,
            pointer: None,
            element_kind: None,
            expected: None,
            observed: None,
            canonical_task_id: None,
            canonical_kind: None,
            source_kind: None,
            hygiene_finding: None,
            source_spans: TaskSourceSpans::default(),
            schema_index: Vec::new(),
        }
    }

    /// Map a probe reconciliation mismatch onto a requeue payload.
    ///
    /// `io` cannot depend on `app`, so the runner exposes
    /// [`crate::io::probe_runner::ProbeRequeue`] and this helper (in `app`)
    /// performs the mapping: the requeue task id/target key/reason/status/
    /// sanitized response and element details are copied, while
    /// `canonical_task_id` is the owning fragment task id and
    /// `canonical_kind` is derived from its `route:`/`schema:` prefix.
    /// `source_kind` is left `None` here because the runner does not carry it;
    /// callers that know the canonical schema task's source kind can set it
    /// with [`Self::with_source_kind`].
    #[must_use]
    pub fn from_probe_requeue(requeue: &crate::io::probe_runner::ProbeRequeue) -> Self {
        let canonical_kind = requeue
            .task_id
            .split_once(':')
            .and_then(|(prefix, _)| match prefix {
                "route" => Some(TaskKind::Route.as_str().to_owned()),
                "schema" => Some(TaskKind::Schema.as_str().to_owned()),
                _ => None,
            });
        Self {
            task_id: requeue.requeue_task_id(),
            target_key: requeue.target_key.clone(),
            reason: requeue.verdict.clone(),
            http_status: requeue.http_status,
            response_json: requeue.response_json_string(),
            pointer: requeue.pointer.clone(),
            element_kind: requeue.element_kind.clone(),
            expected: requeue.expected.clone(),
            observed: requeue.observed.clone(),
            canonical_task_id: Some(requeue.task_id.clone()),
            canonical_kind,
            source_kind: None,
            hygiene_finding: None,
            source_spans: TaskSourceSpans::default(),
            schema_index: Vec::new(),
        }
    }

    /// Set the owning canonical schema task's draft source kind.
    #[must_use]
    pub fn with_source_kind(mut self, source_kind: SourceKind) -> Self {
        self.source_kind = Some(source_kind);
        self
    }
}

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
    /// Discovery-time auth hint carried by route payloads, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security: Option<SecurityHint>,
    /// Framework operation/view name carried by route payloads, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_name: Option<String>,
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
        .with_property_metadata(input.property_metadata.clone()),
        schema_index: schema_index.to_vec(),
    });
    let payload_json = payload.to_json()?;
    let mut task = Task::pending(task_id, TaskKind::Schema, input.name.clone());
    task.discovery_source = Some(input.discovery_source.as_str().to_owned());
    task.payload_json = Some(payload_json);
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
    let (source_spans, stored_index, source_kind, security, view_name, requeue) = match &payload {
        Some(TaskPayload::Schema(schema)) => (
            schema.source_spans.clone(),
            schema.schema_index.clone(),
            Some(schema.source_kind),
            None,
            None,
            None,
        ),
        Some(TaskPayload::Route(route)) => (
            route.source_spans.clone(),
            route.schema_index.clone(),
            None,
            route.security,
            route.view_name.clone(),
            None,
        ),
        Some(TaskPayload::Requeue(payload)) => (
            payload.source_spans.clone(),
            payload.schema_index.clone(),
            payload.source_kind,
            None,
            None,
            Some(payload.clone()),
        ),
        None => (
            TaskSourceSpans::default(),
            Vec::new(),
            None,
            None,
            None,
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
        security,
        view_name,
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
    Ok(VerifiedFragment {
        task_id: fragment.task_id().to_owned(),
        kind: fragment.kind().as_str().to_owned(),
        target_key: fragment.target_key(),
        fragment_json: serde_json::to_string(fragment)?,
        evidence_json: evidence_json.into(),
        kept_element_count,
        updated_at: updated_at.into(),
    })
}

/// Structured error returned by the shared [`App`] service layer.
#[derive(Debug)]
pub enum AppError {
    /// State store error.
    Store(StoreError),
    /// Filesystem error (for example canonicalizing the repository root).
    Io(std::io::Error),
    /// JSON serialization error while recording metadata or payloads.
    Json(serde_json::Error),
    /// Task/claim payload validation error.
    Payload(PayloadError),
    /// Framework adapter discovery error.
    Adapter(AdapterError),
    /// An `--include` glob pattern is invalid.
    InvalidGlobPattern {
        /// Rejected pattern text.
        pattern: String,
        /// Human-readable reason.
        reason: String,
    },
    /// The app was constructed with [`App::new`] without opening a workspace.
    WorkspaceNotOpen {
        /// Repository root recorded on the app, if any.
        repo_root: Option<PathBuf>,
    },
    /// OpenAPI emission failed (for example a dangling `$ref` or a duplicate
    /// schema/operation).
    Emit(EmitError),
    /// The citation reader could not be constructed for the repository root.
    Citation(CitationError),
    /// A submitted fragment's canonical task id has no task row.
    TaskNotFound {
        /// Task id the fragment answers.
        task_id: String,
    },
    /// A submitted fragment's task is not currently claimed under the
    /// supplied `claim_id`.
    TaskNotClaimed {
        /// Task id the fragment answers.
        task_id: String,
        /// Claim id supplied with the submission.
        claim_id: String,
        /// Current task status (`pending`, `claimed`, `done`, `excluded`).
        status: String,
    },
    /// A submitted schema fragment's `source_kind` disagrees with the stored
    /// `SchemaTaskPayload.source_kind` of its claimed task.
    SourceKindMismatch {
        /// Canonical schema task id.
        task_id: String,
        /// Source kind recorded in the claimed task payload.
        expected: SourceKind,
        /// Source kind claimed by the submitted fragment.
        submitted: SourceKind,
    },
    /// A stored verified fragment or its `evidence_json` could not be parsed.
    InvalidStoredFragment {
        /// Task id of the offending stored row.
        task_id: String,
        /// Human-readable reason.
        reason: String,
    },
    /// Fallback route registration was rejected (invalid method/path,
    /// deterministic-route override, duplicate agent route, or failed
    /// citation gate).
    RegisterRoute(RegisterRouteError),
    /// A probe plan could not be loaded or validated (missing file, bad TOML,
    /// invalid steps, or a remote host refused by the safety policy).
    Probe(ProbeError),
    /// Probe execution failed before any HTTP request (for example a missing
    /// `[auth]` environment variable).
    ProbeRun(ProbeRunError),
    /// The external `vimanam surface` hygiene check failed to run or returned
    /// invalid Contract v2 JSON. Missing/old `vimanam` binaries degrade
    /// cleanly instead of returning this error.
    Check(VimanamError),
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(err) => write!(f, "store error: {err}"),
            Self::Io(err) => write!(f, "io error: {err}"),
            Self::Json(err) => write!(f, "JSON error: {err}"),
            Self::Payload(err) => write!(f, "payload error: {err}"),
            Self::Adapter(err) => write!(f, "adapter error: {err}"),
            Self::InvalidGlobPattern { pattern, reason } => {
                write!(f, "invalid glob pattern {pattern:?}: {reason}")
            }
            Self::WorkspaceNotOpen { repo_root } => match repo_root {
                Some(root) => write!(
                    f,
                    "workspace for {} is not open; use App::open or App::init",
                    root.display()
                ),
                None => f.write_str("workspace is not open; use App::open or App::init"),
            },
            Self::Emit(err) => write!(f, "emit error: {err}"),
            Self::Citation(err) => write!(f, "citation reader error: {err}"),
            Self::TaskNotFound { task_id } => {
                write!(f, "no task row for fragment task_id {task_id:?}")
            }
            Self::TaskNotClaimed {
                task_id,
                claim_id,
                status,
            } => write!(
                f,
                "task {task_id:?} (status {status}) is not claimed by {claim_id:?}"
            ),
            Self::SourceKindMismatch {
                task_id,
                expected,
                submitted,
            } => write!(
                f,
                "schema task {task_id:?} payload source_kind is {:?} but fragment submits source_kind {:?}",
                expected.as_str(),
                submitted.as_str()
            ),
            Self::InvalidStoredFragment { task_id, reason } => {
                write!(f, "invalid stored fragment for task {task_id:?}: {reason}")
            }
            Self::RegisterRoute(err) => write!(f, "register route error: {err}"),
            Self::Probe(err) => write!(f, "probe error: {err}"),
            Self::ProbeRun(err) => write!(f, "probe run error: {err}"),
            Self::Check(err) => write!(f, "check error: {err}"),
        }
    }
}

impl std::error::Error for AppError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Store(err) => Some(err),
            Self::Io(err) => Some(err),
            Self::Json(err) => Some(err),
            Self::Payload(err) => Some(err),
            Self::Adapter(err) => Some(err),
            Self::Emit(err) => Some(err),
            Self::Citation(err) => Some(err),
            Self::InvalidGlobPattern { .. }
            | Self::WorkspaceNotOpen { .. }
            | Self::TaskNotFound { .. }
            | Self::TaskNotClaimed { .. }
            | Self::SourceKindMismatch { .. }
            | Self::InvalidStoredFragment { .. } => None,
            Self::RegisterRoute(err) => Some(err),
            Self::Probe(err) => Some(err),
            Self::ProbeRun(err) => Some(err),
            Self::Check(err) => Some(err),
        }
    }
}

impl From<StoreError> for AppError {
    fn from(err: StoreError) -> Self {
        Self::Store(err)
    }
}

impl From<std::io::Error> for AppError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<serde_json::Error> for AppError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

impl From<PayloadError> for AppError {
    fn from(err: PayloadError) -> Self {
        Self::Payload(err)
    }
}

impl From<AdapterError> for AppError {
    fn from(err: AdapterError) -> Self {
        Self::Adapter(err)
    }
}

impl From<FragmentError> for AppError {
    fn from(err: FragmentError) -> Self {
        Self::Payload(PayloadError::Fragment(err))
    }
}

impl From<EmitError> for AppError {
    fn from(err: EmitError) -> Self {
        Self::Emit(err)
    }
}

impl From<CitationError> for AppError {
    fn from(err: CitationError) -> Self {
        Self::Citation(err)
    }
}

impl From<RegisterRouteError> for AppError {
    fn from(err: RegisterRouteError) -> Self {
        Self::RegisterRoute(err)
    }
}

impl From<VimanamError> for AppError {
    fn from(err: VimanamError) -> Self {
        Self::Check(err)
    }
}

/// Summary returned by [`App::discover`].
///
/// Counts describe the discovery run (idempotent re-runs report the same
/// counts even though existing task rows are updated in place).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverSummary {
    /// Adapter ids that detected the repository and ran discovery, in
    /// registration order.
    pub adapters_used: Vec<String>,
    /// Phase 1.5 schema tasks discovered (and enqueued/upserted).
    pub schemas_enqueued: usize,
    /// Phase 2 route tasks discovered (and enqueued/upserted).
    pub routes_enqueued: usize,
    /// Excluded routes recorded as `excluded` task rows.
    pub exclusions: usize,
    /// Total number of task rows in the workspace after discovery.
    pub tasks_total: usize,
}

/// Pending task counts by kind after a [`App::next`] claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TaskCounts {
    /// Pending schema tasks.
    pub schema: usize,
    /// Pending route tasks.
    pub route: usize,
    /// Pending requeue tasks.
    pub requeue: usize,
    /// Sum of all pending task kinds.
    pub total: usize,
}

/// Result of [`App::next`]: a leased batch of claim payloads plus remaining
/// pending counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NextBatch {
    /// Lease/claim id shared by all tasks in this batch.
    pub claim_id: String,
    /// Claimed task payloads.
    pub tasks: Vec<ClaimPayload>,
    /// Pending task counts remaining after this claim.
    pub remaining_counts: TaskCounts,
}

/// Structured input for [`App::register_route`].
///
/// Mirrors the CLI flags for `nasca register-route`: a raw HTTP method and
/// route path, an optional transport (defaults to HTTP), the required
/// operation citation, and an optional handler citation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterRouteInput {
    /// HTTP method spelling (case-insensitive, canonicalized by `App`).
    pub method: String,
    /// Raw route path; must start with `/` and contain no whitespace/control
    /// characters.
    pub path: String,
    /// How the route is served; `None` defaults to [`Transport::Http`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<Transport>,
    /// Citation of the route registration / router declaration (operation
    /// anchor).
    pub operation_citation: Citation,
    /// Optional handler declaration citation (rules 1–4 only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handler_citation: Option<Citation>,
}

impl RegisterRouteInput {
    /// Construct an input with default HTTP transport and no handler citation.
    #[must_use]
    pub fn new(
        method: impl Into<String>,
        path: impl Into<String>,
        operation_citation: Citation,
    ) -> Self {
        Self {
            method: method.into(),
            path: path.into(),
            transport: None,
            operation_citation,
            handler_citation: None,
        }
    }

    /// Set the route transport (an omitted transport defaults to HTTP).
    #[must_use]
    pub fn with_transport(mut self, transport: Transport) -> Self {
        self.transport = Some(transport);
        self
    }

    /// Attach an optional handler citation.
    #[must_use]
    pub fn with_handler_citation(mut self, citation: Citation) -> Self {
        self.handler_citation = Some(citation);
        self
    }
}

/// Structured result of [`App::register_route`].
///
/// On success the task row has already been enqueued as a pending `route`
/// task with `discovery_source = agent_registered` and a complete
/// [`RouteTaskPayload`]. On failure nothing is enqueued.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterRouteResult {
    /// Canonical task id (`route:METHOD /path`).
    pub task_id: String,
    /// Canonical uppercase HTTP method.
    pub method: Method,
    /// Validated raw route path from the request.
    pub path: String,
    /// Route transport (`http` when omitted in the input).
    pub transport: Transport,
    /// Verified operation citation.
    pub operation_citation: Citation,
    /// Verified handler citation, when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handler_citation: Option<Citation>,
    /// Route discovery source (always `agent_registered`).
    pub discovery_source: DiscoverySource,
    /// Enqueued task status (always `pending` on success).
    pub status: TaskStatus,
}

/// An exact integer ratio with a rounded basis-point representation.
///
/// `basis_points` is `round(numerator * 10_000 / denominator)` using integer
/// arithmetic (half up), or `0` when `denominator == 0`. Serializing an
/// integer rate avoids floating-point `NaN`/`infinity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rate {
    /// Ratio numerator.
    pub numerator: usize,
    /// Ratio denominator.
    pub denominator: usize,
    /// Rounded basis points (`0..=10_000` for ratios <= 1), or `0` when the
    /// denominator is zero.
    pub basis_points: u32,
}

impl Rate {
    /// Build a rate from numerator and denominator counts.
    #[must_use]
    pub fn from_counts(numerator: usize, denominator: usize) -> Self {
        let basis_points = if denominator == 0 {
            0
        } else {
            let numerator = u128::try_from(numerator).unwrap_or(u128::MAX);
            let denominator = u128::try_from(denominator).unwrap_or(u128::MAX);
            let rounded = (numerator
                .saturating_mul(10_000)
                .saturating_add(denominator / 2))
                / denominator;
            u32::try_from(rounded.min(u128::from(u32::MAX))).unwrap_or(u32::MAX)
        };
        Self {
            numerator,
            denominator,
            basis_points,
        }
    }
}

/// Route coverage section of [`Report`].
///
/// Counts `route` tasks by lifecycle status plus deterministic adapter
/// exclusions, which discovery records as `kind = requeue`, `status =
/// excluded`, id `exclude:<METHOD> <path>`. `total` is the sum of `done`,
/// `pending`, `claimed`, and `excluded`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteCoverage {
    /// Total route work items (`done + pending + claimed + excluded`).
    pub total: usize,
    /// Route tasks completed by a verified submission.
    pub done: usize,
    /// Route tasks waiting to be claimed.
    pub pending: usize,
    /// Route tasks currently leased to a claim.
    pub claimed: usize,
    /// Excluded route rows (adapter exclusions plus any excluded route task).
    pub excluded: usize,
    /// Exclusion reason breakdown from stored requeue payloads (`unknown`
    /// when an excluded row has no parseable payload).
    pub excluded_reasons: BTreeMap<String, usize>,
}

/// Drop-rate section of [`Report`].
///
/// `kept` is the sum of `verified_fragments.kept_element_count`; `dropped` is
/// the append-only `drops` row count; `proposed = kept + dropped`. `rate` is
/// `dropped / proposed` as a [`Rate`] (basis points).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropRate {
    /// Total dropped elements in the `drops` table.
    pub dropped: usize,
    /// Total kept elements across verified fragments.
    pub kept: usize,
    /// Total proposed elements (`kept + dropped`).
    pub proposed: usize,
    /// Drop rate (`dropped / proposed`) in basis points.
    pub rate: Rate,
    /// Drop counts keyed by `drops.element_kind` (deterministic order).
    pub by_element_kind: BTreeMap<String, usize>,
    /// Drop counts keyed by `drops.drop_reason` (deterministic order).
    pub by_drop_reason: BTreeMap<String, usize>,
}

/// Evidence-grade mix across kept elements in all verified fragments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceMix {
    /// Total kept elements counted from `evidence_json` records.
    pub total: usize,
    /// Kept elements with `static` evidence.
    #[serde(rename = "static")]
    pub static_count: usize,
    /// Kept elements with `cited` evidence.
    pub cited: usize,
    /// Kept elements with `inferred` evidence.
    pub inferred: usize,
    /// Kept elements with `observed` evidence (any probe count).
    pub observed: usize,
}

/// Hygiene and requeue-task section of [`Report`].
///
/// Counts `requeue` task rows by status, reason, and vimanam hygiene
/// finding code, excluding adapter route exclusions (stored as
/// `kind = requeue`, `status = excluded`, id `exclude:*`), which are
/// counted only under route coverage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HygieneStats {
    /// Total `requeue` task rows.
    pub requeue_tasks: usize,
    /// Pending requeue tasks.
    pub pending: usize,
    /// Currently claimed requeue tasks.
    pub claimed: usize,
    /// Completed requeue tasks.
    pub done: usize,
    /// Excluded requeue rows (excluding adapter route exclusions).
    pub excluded: usize,
    /// Requeue reason breakdown from stored payloads.
    pub by_reason: BTreeMap<String, usize>,
    /// Number of requeue payloads carrying a `hygiene_finding` code.
    pub hygiene_findings: usize,
    /// Counts keyed by stored `hygiene_finding` code.
    pub by_hygiene_finding: BTreeMap<String, usize>,
}

/// One probe-run entry in [`ProbeStats`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeRunReport {
    /// Store row id, when assigned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    /// Base URL that was probed.
    pub base_url: String,
    /// Run start timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    pub started_at: String,
    /// Run finish timestamp, when finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    /// Parsed `summary_json`, when present (malformed JSON is preserved as a
    /// JSON string).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<serde_json::Value>,
}

/// Live-probe section of [`Report`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeStats {
    /// Total `probe_runs` rows.
    pub runs: usize,
    /// Probe runs with a `finished_at` timestamp.
    pub finished: usize,
    /// Probe runs without a `finished_at` timestamp.
    pub unfinished: usize,
    /// Probe-run entries in store id order.
    pub entries: Vec<ProbeRunReport>,
}

/// Serializable scorecard returned by [`App::report`] and `nasca report`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// Route coverage by status and exclusion reason.
    pub route_coverage: RouteCoverage,
    /// Drop counts, rate, and breakdowns.
    pub drop_rate: DropRate,
    /// Evidence-grade mix across kept elements.
    pub evidence_mix: EvidenceMix,
    /// Hygiene/requeue task statistics.
    pub hygiene: HygieneStats,
    /// Probe-run statistics and summaries.
    pub probes: ProbeStats,
}

/// Options controlling an [`App::probe`] run.
///
/// `run` carries the runner bounds (`timeout`, `max_response_size`, and the
/// opt-in `check_unauthenticated` flag); `policy` carries the remote-host
/// safety lock (`allow_remote` + `confirm_remote`). Loading a plan under this
/// policy refuses a non-localhost `base_url` unless both remote flags are set.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProbeOptions {
    /// HTTP runner bounds and optional unauthenticated check.
    pub run: RunOptions,
    /// Remote-host safety policy (localhost-only by default).
    pub policy: BaseUrlPolicy,
}

impl ProbeOptions {
    /// Options with default runner bounds and the given remote policy.
    #[must_use]
    pub fn new(policy: BaseUrlPolicy) -> Self {
        Self {
            run: RunOptions::default(),
            policy,
        }
    }

    /// Override the per-exchange timeout.
    #[must_use]
    pub fn with_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.run.timeout = timeout;
        self
    }

    /// Override the response-body byte cap.
    #[must_use]
    pub fn with_max_response_size(mut self, max_response_size: usize) -> Self {
        self.run.max_response_size = max_response_size;
        self
    }

    /// Enable or disable the optional unauthenticated pre-step check.
    #[must_use]
    pub fn with_check_unauthenticated(mut self, check_unauthenticated: bool) -> Self {
        self.run.check_unauthenticated = check_unauthenticated;
        self
    }
}

/// A source accepted by [`App::probe`]: a plan file path (absolute, or
/// relative to the repository root) or an already-loaded [`ProbePlan`].
pub trait ProbePlanSource {
    /// Load or clone the plan, enforcing `policy` on its `base_url`.
    fn load_probe_plan(
        self,
        repo_root: &Path,
        policy: BaseUrlPolicy,
    ) -> Result<ProbePlan, ProbeError>;
}

impl ProbePlanSource for &Path {
    fn load_probe_plan(
        self,
        repo_root: &Path,
        policy: BaseUrlPolicy,
    ) -> Result<ProbePlan, ProbeError> {
        let path = if self.is_absolute() {
            self.to_path_buf()
        } else {
            repo_root.join(self)
        };
        ProbePlan::from_path_with_policy(path, policy)
    }
}

impl ProbePlanSource for PathBuf {
    fn load_probe_plan(
        self,
        repo_root: &Path,
        policy: BaseUrlPolicy,
    ) -> Result<ProbePlan, ProbeError> {
        self.as_path().load_probe_plan(repo_root, policy)
    }
}

impl ProbePlanSource for &PathBuf {
    fn load_probe_plan(
        self,
        repo_root: &Path,
        policy: BaseUrlPolicy,
    ) -> Result<ProbePlan, ProbeError> {
        self.as_path().load_probe_plan(repo_root, policy)
    }
}

impl ProbePlanSource for &str {
    fn load_probe_plan(
        self,
        repo_root: &Path,
        policy: BaseUrlPolicy,
    ) -> Result<ProbePlan, ProbeError> {
        Path::new(self).load_probe_plan(repo_root, policy)
    }
}

impl ProbePlanSource for String {
    fn load_probe_plan(
        self,
        repo_root: &Path,
        policy: BaseUrlPolicy,
    ) -> Result<ProbePlan, ProbeError> {
        Path::new(&self).load_probe_plan(repo_root, policy)
    }
}

impl ProbePlanSource for &String {
    fn load_probe_plan(
        self,
        repo_root: &Path,
        policy: BaseUrlPolicy,
    ) -> Result<ProbePlan, ProbeError> {
        Path::new(self).load_probe_plan(repo_root, policy)
    }
}

impl ProbePlanSource for &ProbePlan {
    fn load_probe_plan(
        self,
        _repo_root: &Path,
        policy: BaseUrlPolicy,
    ) -> Result<ProbePlan, ProbeError> {
        validate_base_url(self.base_url(), policy)?;
        Ok(self.clone())
    }
}

impl ProbePlanSource for ProbePlan {
    fn load_probe_plan(
        self,
        _repo_root: &Path,
        policy: BaseUrlPolicy,
    ) -> Result<ProbePlan, ProbeError> {
        validate_base_url(self.base_url(), policy)?;
        Ok(self)
    }
}

/// Structured result of [`App::probe`] / `nasca probe` / `nasca_probe`.
///
/// Contains only sanitized step summaries (never auth values, response
/// bodies, saved values, or resolved paths) plus persistence counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeAppResult {
    /// Row id of the persisted `probe_runs` entry.
    pub probe_run_id: i64,
    /// Sanitized per-step summaries in execution order.
    pub steps: Vec<StepSummary>,
    /// Confirmed observations reported by reconciliation.
    pub confirmed: usize,
    /// Mismatch observations reported by reconciliation.
    pub mismatched: usize,
    /// Steps that produced no reconciliation (errors, no target, no response).
    pub skipped: usize,
    /// Kept evidence records upgraded in `verified_fragments.evidence_json`.
    pub updates_applied: usize,
    /// Evidence updates skipped because the fragment row or kept pointer was
    /// absent (new pointers are never appended).
    pub updates_skipped: usize,
    /// Requeue task rows written (one per unique `requeue:<target_key>`,
    /// including terminal rows reopened to `pending`).
    pub requeues_enqueued: usize,
    /// Validated probe plan `base_url`.
    pub base_url: String,
}

/// Result status of [`App::check`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CheckStatus {
    /// `vimanam surface` ran and its Contract v2 surface was ingested.
    Ready,
    /// `vimanam` is missing, too old, or lacks the `surface` subcommand; the
    /// check degraded cleanly with no requeues.
    Degraded {
        /// Clear warning explaining why the hygiene check was skipped.
        reason: String,
    },
}

/// Structured result of [`App::check`] / `nasca check` / `nasca_check`.
///
/// `findings` are sorted and deduplicated by `(kind, task_id, pointer)`;
/// `requeues_enqueued` counts one `requeue:<target_key>` row per distinct
/// canonical route/schema task affected (including reopened terminal rows).
/// On a degraded status, `findings` is empty, `requeues_enqueued` is zero,
/// and `version` is `Some(..)` only when a version string was obtained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    /// Readiness or clean-degradation status.
    pub status: CheckStatus,
    /// Parsed `vimanam` version, when known.
    pub version: Option<String>,
    /// Sorted, deduplicated hygiene findings.
    pub findings: Vec<HygieneFinding>,
    /// Requeue task rows written or reopened (one per affected canonical task).
    pub requeues_enqueued: usize,
    /// Resolved path of the assembled OpenAPI spec that was checked.
    pub spec_path: PathBuf,
    /// SHA-256 of the spec reported by `vimanam surface` (`None` when degraded).
    pub file_sha256: Option<String>,
}

/// Shared application service over `.nasca/state.db`.
///
/// The CLI and MCP server both delegate to this type so they emit identical
/// payloads.
///
/// # Workspace lifecycle
///
/// - [`App::init`] canonicalizes the repository root, opens/initializes
///   `.nasca/state.db`, and pins `repo_path`, the current git commit (empty
///   string when the repo is not a git repository or `git` fails), detected
///   built-in adapter ids, and `created_at` in the `meta` table. Re-running
///   `init` is idempotent: it updates the pinned metadata in place, preserves
///   the original `created_at`, and never touches `tasks`,
///   `verified_fragments`, or other workspace tables.
/// - [`App::open`] opens an existing workspace (creating the SQLite schema if
///   missing) without rewriting `meta`.
///
/// # Discovery and exclusions
///
/// [`App::discover`] parses `--include` strings into [`GlobPattern`]s
/// (empty/control-character patterns and patterns whose brace expansion
/// exceeds [`MAX_BRACE_EXPANSIONS`] return
/// [`AppError::InvalidGlobPattern`]), runs the built-in adapter registry, and
/// upserts schema tasks before route tasks in one transaction. Task ids are
/// deterministic (`schema:<name>`, `route:<METHOD> <path>`), and
/// `Store::enqueue_task` preserves an existing task's status and lease on
/// re-discovery.
///
/// Excluded routes are recorded as task rows with id
/// `exclude:<METHOD> <path>`, `kind = requeue`, `status = excluded`, and a
/// [`TaskPayload::Requeue`] payload whose `reason` is the adapter's exclusion
/// reason. They are never returned by [`App::next`] (which only claims
/// pending or stale-claimed rows) and can be counted with
/// `Store::list_tasks(None, Some(TaskStatus::Excluded))`.
///
/// # Claim priority and payload errors
///
/// [`App::next`] with an explicit kind filters to that kind. With `kind =
/// None` it claims in strict priority waves: schema tasks first, then routes,
/// then requeues, returning the first non-empty wave. Each claimed task is
/// assembled into a [`ClaimPayload`] with a fresh schema index built from
/// `verified_fragments` (falling back to the payload's stored index when no
/// verified schema fragments exist yet), lease metadata, source spans,
/// `source_kind`, and route `security`/`view_name` (plus requeue evidence for
/// requeue tasks). A malformed stored payload returns [`AppError::Payload`]
/// after releasing the whole claim batch back to `pending` via
/// [`Store::release_claim`], so valid co-claimed tasks are immediately
/// recoverable.
#[derive(Debug, Default)]
pub struct App {
    repo_root: Option<PathBuf>,
    store: Option<Store>,
}

impl App {
    /// Create an `App` rooted at `repo_root` without opening its workspace.
    ///
    /// Use [`App::open`] or [`App::init`] to get an app with a live store.
    pub fn new(repo_root: impl Into<PathBuf>) -> Self {
        Self {
            repo_root: Some(repo_root.into()),
            store: None,
        }
    }

    /// Open an existing workspace rooted at `repo_root`.
    ///
    /// The repository root is canonicalized and `<repo>/.nasca/state.db` is
    /// opened (creating/migrating the schema if necessary). Metadata is not
    /// rewritten; use [`App::init`] to pin or refresh it.
    pub fn open(repo_root: impl AsRef<Path>) -> Result<Self, AppError> {
        let repo_root = fs::canonicalize(repo_root.as_ref())?;
        let store = Store::open_workspace(&repo_root)?;
        Ok(Self {
            repo_root: Some(repo_root),
            store: Some(store),
        })
    }

    /// Initialize (or re-initialize) the workspace rooted at `repo_root`.
    ///
    /// Writes the pinned metadata row (`repo_path`, `git_commit`,
    /// `adapters_json`, `created_at`) via [`Store::set_meta`]. Re-init updates
    /// metadata in place without clobbering tasks or verified fragments.
    pub fn init(repo_root: impl AsRef<Path>) -> Result<Self, AppError> {
        let repo_root = fs::canonicalize(repo_root.as_ref())?;
        let mut store = Store::open_workspace(&repo_root)?;
        let existing_created_at = store.get_meta()?.map(|meta| meta.created_at);
        let registry = AdapterRegistry::with_builtin_adapters();
        let detected = registry.detect_all(&repo_root);
        let adapters_json = serde_json::to_string(&detected)?;
        let meta = Meta {
            repo_path: repo_root.to_string_lossy().into_owned(),
            git_commit: git_head(&repo_root),
            adapters_json,
            created_at: existing_created_at.unwrap_or_else(|| format_timestamp(unix_now())),
        };
        store.set_meta(&meta)?;
        Ok(Self {
            repo_root: Some(repo_root),
            store: Some(store),
        })
    }

    /// Return the repository root this app was initialized with, if any.
    pub fn repo_root(&self) -> Option<&Path> {
        self.repo_root.as_deref()
    }

    /// Borrow the open state store, if this app was opened/initialized.
    pub fn store(&self) -> Option<&Store> {
        self.store.as_ref()
    }

    /// Mutably borrow the open state store, if this app was opened/initialized.
    pub fn store_mut(&mut self) -> Option<&mut Store> {
        self.store.as_mut()
    }

    fn require_store(&self) -> Result<&Store, AppError> {
        self.store
            .as_ref()
            .ok_or_else(|| AppError::WorkspaceNotOpen {
                repo_root: self.repo_root.clone(),
            })
    }

    fn require_store_mut(&mut self) -> Result<&mut Store, AppError> {
        self.store
            .as_mut()
            .ok_or_else(|| AppError::WorkspaceNotOpen {
                repo_root: self.repo_root.clone(),
            })
    }

    /// Discover schemas, routes, and exclusions and enqueue them as tasks.
    ///
    /// `includes` are raw `--include` glob patterns; an invalid pattern
    /// returns [`AppError::InvalidGlobPattern`].
    pub fn discover(&mut self, includes: &[String]) -> Result<DiscoverSummary, AppError> {
        let patterns = parse_include_patterns(includes)?;
        self.discover_with_patterns(&patterns)
    }

    /// Discover using already-parsed glob patterns.
    pub fn discover_globs(
        &mut self,
        includes: &[GlobPattern],
    ) -> Result<DiscoverSummary, AppError> {
        self.discover_with_patterns(includes)
    }

    fn discover_with_patterns(
        &mut self,
        includes: &[GlobPattern],
    ) -> Result<DiscoverSummary, AppError> {
        let repo_root = self
            .repo_root
            .as_ref()
            .ok_or_else(|| AppError::WorkspaceNotOpen { repo_root: None })?
            .clone();
        // Fail fast on an un-opened workspace before running any adapter.
        self.require_store()?;
        let registry = AdapterRegistry::with_builtin_adapters();
        let discovery = registry.discover(&repo_root, includes)?;

        let schema_inputs = schema_inputs_from_discovery(&discovery);
        let route_inputs = route_inputs_from_discovery(&discovery);
        let exclusion_tasks = discovery
            .exclusions
            .iter()
            .map(build_exclusion_task)
            .collect::<Result<Vec<_>, PayloadError>>()?;

        let fragments = self.require_store()?.list_verified_fragments()?;
        let schema_index = schema_index_from_verified_fragments(&fragments);

        let schema_tasks = build_schema_tasks(&schema_inputs, &schema_index)?;
        let route_tasks = build_route_tasks(&route_inputs, &schema_index)?;

        let summary = DiscoverSummary {
            adapters_used: discovery
                .adapters_used
                .iter()
                .map(|id| (*id).to_owned())
                .collect(),
            schemas_enqueued: schema_tasks.len(),
            routes_enqueued: route_tasks.len(),
            exclusions: exclusion_tasks.len(),
            tasks_total: 0,
        };

        let store = self.require_store_mut()?;
        store.with_transaction(|tx| {
            for task in schema_tasks
                .iter()
                .chain(route_tasks.iter())
                .chain(exclusion_tasks.iter())
            {
                tx.enqueue_task(task)?;
            }
            Ok(())
        })?;
        let tasks_total = store.count_tasks()?;
        Ok(DiscoverSummary {
            tasks_total,
            ..summary
        })
    }

    /// Claim the next batch of tasks using the default five-minute lease and
    /// the system clock.
    ///
    /// With `kind = None`, schema tasks are claimed before routes, and routes
    /// before requeues (see [`App`] docs). The claim is strict-wave, not a
    /// cross-kind max-fill: the first priority kind with a claimable task
    /// supplies the whole batch (up to `batch`), even when fewer than `batch`
    /// tasks exist in that wave. Callers that want a mixed, full batch can
    /// issue separate `next(Some(kind), batch)` calls per kind.
    ///
    /// If any claimed task's payload fails validation, the whole claim batch
    /// is released back to `pending` (via [`Store::release_claim`]) before the
    /// error is returned, so a valid co-claimed task is immediately claimable
    /// again rather than waiting for lease expiry.
    pub fn next(&mut self, kind: Option<TaskKind>, batch: usize) -> Result<NextBatch, AppError> {
        self.next_at(kind, batch, DEFAULT_LEASE_TTL_SECS, unix_now())
    }

    /// Claim the next batch of tasks with an explicit lease TTL and clock for
    /// deterministic tests.
    pub fn next_at(
        &mut self,
        kind: Option<TaskKind>,
        batch: usize,
        lease_ttl_secs: i64,
        now_secs: i64,
    ) -> Result<NextBatch, AppError> {
        let store = self.require_store_mut()?;
        let claim = match kind {
            Some(kind) => store.claim_batch_at(Some(kind), batch, lease_ttl_secs, now_secs)?,
            None => {
                let mut first_empty = None;
                let mut found = None;
                for priority in CLAIM_PRIORITY_KINDS {
                    let candidate =
                        store.claim_batch_at(Some(priority), batch, lease_ttl_secs, now_secs)?;
                    if !candidate.tasks.is_empty() {
                        found = Some(candidate);
                        break;
                    }
                    if first_empty.is_none() {
                        first_empty = Some(candidate);
                    }
                }
                found
                    .or(first_empty)
                    .expect("claim priority list always yields a batch")
            }
        };

        let fragments = store.list_verified_fragments()?;
        let fresh_index = schema_index_from_verified_fragments(&fragments);
        let override_index = if fresh_index.is_empty() {
            None
        } else {
            Some(fresh_index.as_slice())
        };

        let mut tasks = Vec::with_capacity(claim.tasks.len());
        for task in &claim.tasks {
            let mut payload = match build_claim_payload_with_schema_index(
                task,
                &claim.claim_id,
                override_index,
            ) {
                Ok(payload) => payload,
                Err(err) => {
                    store.release_claim(&claim.claim_id)?;
                    return Err(err.into());
                }
            };
            payload.lease_ttl_secs = Some(lease_ttl_secs);
            tasks.push(payload);
        }

        let remaining_counts = TaskCounts {
            schema: store
                .list_tasks(Some(TaskKind::Schema), Some(TaskStatus::Pending))?
                .len(),
            route: store
                .list_tasks(Some(TaskKind::Route), Some(TaskStatus::Pending))?
                .len(),
            requeue: store
                .list_tasks(Some(TaskKind::Requeue), Some(TaskStatus::Pending))?
                .len(),
            total: 0,
        };
        let remaining_counts = TaskCounts {
            total: remaining_counts.schema + remaining_counts.route + remaining_counts.requeue,
            ..remaining_counts
        };

        Ok(NextBatch {
            claim_id: claim.claim_id,
            tasks,
            remaining_counts,
        })
    }

    /// Submit one `DraftFragment` as a JSON payload for a claimed task.
    ///
    /// `payload` is the blueprint §5 JSON (either a `schema` or a `route`
    /// variant, or an error for any other `kind`). The payload is parsed,
    /// validated, and run through the full citation gate; see
    /// [`App::submit_fragment`] for the semantics.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Json`] when the payload is not valid JSON or uses
    /// an unknown fragment `kind`, and [`AppError::Payload`] when it fails
    /// contract validation. Nothing is mutated before the payload parses,
    /// validates, and answers a task claimed under `claim_id`.
    pub fn submit(&mut self, claim_id: &str, payload: &str) -> Result<SubmitResult, AppError> {
        let fragment: DraftFragment = serde_json::from_str(payload)?;
        self.submit_fragment(claim_id, &fragment)
    }

    /// Submit a validated `DraftFragment` for a task claimed under
    /// `claim_id`, verify every citation, and store the kept fragment, drops,
    /// and — only when every element passed — the task completion atomically.
    ///
    /// # Claim resolution
    ///
    /// `claim_id` is **required**: submission completes a lease. The fragment
    /// must answer its canonical task row (`schema:<name>` for a schema
    /// fragment, `route:<METHOD> <path>` for a route fragment) with a
    /// matching `kind` and `target_key`. That canonical task row must exist
    /// (otherwise [`AppError::TaskNotFound`] is returned before any requeue
    /// resolution). When the canonical task is currently claimed under
    /// `claim_id`, the submission completes it. Otherwise (typically because
    /// a probe mismatch or hygiene finding requeued an already-`done`
    /// target) the submission completes the earliest requeue task claimed
    /// under `claim_id` with the same `target_key`, and the verified fragment
    /// row is **updated in place** under the canonical task id. The fragment
    /// row, its `evidence_json`, and every `drops` row appended by a requeue
    /// submission remain attributed to the **canonical** task id (the
    /// fragment's `task_id`); only the completed task lease belongs to the
    /// requeue task. If no matching claimed task exists the submission fails
    /// with [`AppError::TaskNotClaimed`] before any verification or mutation.
    ///
    /// # Source-kind authority
    ///
    /// For a schema fragment, `source_kind` is resolved from the claimed
    /// canonical task's stored [`TaskPayload::Schema`]
    /// (`SchemaTaskPayload.source_kind`), never trusted from the submitted
    /// fragment. A submitted `SchemaFragment.source_kind` that disagrees is
    /// rejected with [`AppError::SourceKindMismatch`] before verification or
    /// any mutation, so an LLM draft cannot claim the deterministic-static
    /// citation exemption.
    ///
    /// # Verification
    ///
    /// Anchor rules come from [`AdapterRegistry::anchor_rules`] over the
    /// built-in adapters that detect this repository (a repository no adapter
    /// detects gets the documented empty policy, which fails closed for
    /// framework-symbol anchors). Each element is verified with
    /// [`CitationReader::verify_element_citation`]
    /// (Rust/Python language selection by file extension). Two element
    /// shapes have no stable code anchor and are verified for rules 1–4 only
    /// (repo confinement, range, span cap, snippet): an inline request body
    /// (its inline fields are anchored individually) and a `default`/`NXX`
    /// response status key (there is no canonical token for a catch-all
    /// status; exact status codes anchor normally). Descriptions are gated on
    /// their parent element's verification and kept as `inferred` only when
    /// the parent passed. The handler citation is supporting context carried
    /// by the contract (shape-validated, returned by `next`) and is not a
    /// separately gated element.
    ///
    /// # Conservation
    ///
    /// `proposed == kept + dropped` always holds: every flattened element is
    /// either kept (stored in `evidence_json` and counted in
    /// `kept_element_count`) or dropped (appended to `drops` with its exact
    /// [`DropReason`]) — never both, never neither.
    ///
    /// # Drop handling and task status
    ///
    /// A submission with `dropped == 0` completes the lease: the task is
    /// marked `done` and [`SubmitResult::task_status`] reports `"done"`. A
    /// submission with `dropped > 0` does **not** complete the lease: the
    /// partial verified fragment (upserted under the canonical task id,
    /// replacing any previous draft) and every drop are still stored — so no
    /// evidence is lost — but the task stays `claimed` under the same
    /// `claim_id` and lease, and `task_status` reports `"claimed"`. This
    /// keeps the retry loop usable: the agent fixes the cited citations and
    /// resubmits the corrected fragment with the **same** `claim_id` without
    /// re-claiming (a fresh `nasca_next` would fail with
    /// [`AppError::TaskNotClaimed`], since the task is no longer pending). If
    /// the agent dies mid-retry, the ordinary stale-lease reclaim resets the
    /// task to `pending` for the next claimer. Assembling a workspace that
    /// still holds such partial fragments is safe and documented: stored
    /// drafts are pruned to the kept pointer set, so dropped elements never
    /// reach `openapi.yaml`/`evidence.json` (see [`App::assemble_into`]).
    ///
    /// # Atomicity
    ///
    /// The verified-fragment upsert, drop appends, and the task-status
    /// change (completion for clean submissions, lease verification for
    /// drop-heavy ones) commit in one transaction ([`Store::submit_fragment`]
    /// / [`Store::stage_fragment`]); a wrong or stale claim rolls everything
    /// back so no fragment row, drop row, or task state changes.
    pub fn submit_fragment(
        &mut self,
        claim_id: &str,
        fragment: &DraftFragment,
    ) -> Result<SubmitResult, AppError> {
        fragment.validate()?;
        let repo_root = self
            .repo_root
            .clone()
            .ok_or_else(|| AppError::WorkspaceNotOpen { repo_root: None })?;
        let task_id = fragment.task_id().to_owned();
        let target_key = fragment.target_key();
        let fragment_kind = fragment.kind();
        let expected_task_kind = match fragment_kind {
            FragmentKind::Schema => TaskKind::Schema,
            FragmentKind::Route => TaskKind::Route,
        };

        // Resolve which claimed task row this submission completes, before
        // touching any file or table. The canonical task row must exist:
        // a requeue updates an existing canonical fragment/task, it never
        // invents one.
        let (canonical_task, submit_task_id) = {
            let store = self.require_store()?;
            let Some(canonical) = store.get_task(&task_id)? else {
                return Err(AppError::TaskNotFound { task_id });
            };
            if canonical.kind != expected_task_kind || canonical.target_key != target_key {
                return Err(AppError::Payload(PayloadError::InvalidPayload {
                    task_id: task_id.clone(),
                    reason: format!(
                        "task {task_id:?} is kind {} with target {:?} but the submitted \
                         {} fragment has target {target_key:?}",
                        canonical.kind.as_str(),
                        canonical.target_key,
                        fragment_kind.as_str()
                    ),
                }));
            }
            let canonical_claimed = canonical.status == TaskStatus::Claimed
                && canonical.claim_id.as_deref() == Some(claim_id);
            let submit_task_id = if canonical_claimed {
                task_id.clone()
            } else {
                // A requeued target: complete the earliest requeue task
                // claimed under this claim for the same target key.
                let requeue = store
                    .list_tasks(Some(TaskKind::Requeue), Some(TaskStatus::Claimed))?
                    .into_iter()
                    .find(|task| {
                        task.claim_id.as_deref() == Some(claim_id) && task.target_key == target_key
                    });
                match requeue {
                    Some(task) => task.id,
                    None => {
                        return Err(AppError::TaskNotClaimed {
                            task_id,
                            claim_id: claim_id.to_owned(),
                            status: canonical.status.as_str().to_owned(),
                        });
                    }
                }
            };
            (canonical, submit_task_id)
        };

        // Schema source kind is authoritative from the claimed task's stored
        // payload, never from the submitted fragment: an LLM-drafted schema
        // must not be able to self-declare `deterministic_static` and bypass
        // the citation gate.
        let (schema_source_kind, schema_property_metadata) = match fragment {
            DraftFragment::Schema(schema) => {
                let (claimed, metadata) = stored_schema_source_kind_and_metadata(&canonical_task)?;
                if schema.source_kind != claimed {
                    return Err(AppError::SourceKindMismatch {
                        task_id,
                        expected: claimed,
                        submitted: schema.source_kind,
                    });
                }
                (Some(claimed), metadata)
            }
            DraftFragment::Route(_) => (None, BTreeMap::new()),
        };

        // Citation gate: combined anchor rules over the built-in adapters
        // that detect this repository, via `AdapterRegistry::anchor_rules`.
        // A repository no built-in adapter detects gets the empty policy,
        // which fails closed for framework-symbol anchors (explicit numeric
        // status codes still anchor).
        let reader = CitationReader::new(&repo_root)?;
        let combined_rules = detected_anchor_rules(&repo_root);
        let rules = combined_rules.rules();
        let proposed =
            build_proposed_elements(fragment, schema_source_kind, &schema_property_metadata);
        let proposed_count = proposed.len();
        let (kept, dropped) = verify_proposed_elements(&reader, &rules, &task_id, &proposed);
        let kept_count = kept.len();
        let dropped_count = dropped.len();
        debug_assert_eq!(
            proposed_count,
            kept_count + dropped_count,
            "citation-gate conservation violated for task {task_id:?}"
        );

        let kept_elements: Vec<KeptElementRecord> =
            kept.iter().map(KeptElementRecord::from_verified).collect();
        let drops: Vec<DropSummary> = dropped.iter().map(DropSummary::from_dropped).collect();

        // Atomic store: fragment upsert + drop appends + claim-checked task
        // completion, all-or-nothing.
        let now = format_timestamp(unix_now());
        let evidence = FragmentEvidence {
            task_id: task_id.clone(),
            kind: fragment_kind.as_str().to_owned(),
            target_key: target_key.clone(),
            kept: kept_elements.clone(),
        };
        let row = verified_fragment_from_draft(
            fragment,
            serde_json::to_string(&evidence)?,
            kept_count,
            now.clone(),
        )?;
        let drop_records: Vec<DropRecord> = dropped
            .into_iter()
            .map(|dropped| dropped.into_drop_record(now.clone()))
            .collect();
        // A drop-heavy submission does NOT complete the lease: the partial
        // verified fragment and its drops are still stored atomically (so no
        // evidence is lost), but the task stays claimed under the same
        // claim_id so the agent can resubmit a corrected fragment without
        // re-claiming, and a stale-lease reclaim recovers the task to
        // `pending` if the agent dies mid-retry. Only a clean submission
        // (`dropped == 0`) marks the task done.
        let complete = dropped_count == 0;
        let store = self.require_store_mut()?;
        if submit_task_id == task_id {
            if complete {
                store.submit_fragment(&row, &drop_records, &task_id, claim_id)?;
            } else {
                store.stage_fragment(&row, &drop_records, &task_id, claim_id)?;
            }
        } else {
            // Requeue completion: the fragment row stays under its canonical
            // task id (replacing the previous verified draft), while the
            // requeue task itself completes — or, with drops, stays claimed
            // for a corrected resubmit — under the same claim checks.
            store.with_transaction(|tx| {
                tx.upsert_verified_fragment(&row)?;
                for drop in &drop_records {
                    tx.append_drop(drop)?;
                }
                if complete {
                    if !tx.mark_done_for_claim(&submit_task_id, claim_id)? {
                        return Err(StoreError::InvalidValue(format!(
                            "task {submit_task_id:?} is not claimed by {claim_id:?}"
                        )));
                    }
                } else if !tx.claim_held(&submit_task_id, claim_id)? {
                    return Err(StoreError::InvalidValue(format!(
                        "task {submit_task_id:?} is not claimed by {claim_id:?}"
                    )));
                }
                Ok(())
            })?;
        }

        Ok(SubmitResult {
            task_id,
            claim_id: claim_id.to_owned(),
            kind: fragment_kind,
            target_key,
            proposed: proposed_count,
            kept: kept_count,
            dropped: dropped_count,
            task_status: if complete {
                TaskStatus::Done.as_str().to_owned()
            } else {
                TaskStatus::Claimed.as_str().to_owned()
            },
            kept_elements,
            drops,
        })
    }

    /// Run the `vimanam surface` hygiene check using default options.
    pub fn check_default(&self) -> Result<CheckResult, AppError> {
        self.check(&VimanamOptions::default())
    }

    /// Run the `vimanam surface` hygiene check with an explicit spec path.
    ///
    /// Relative `spec` paths resolve against the repository root; the default
    /// `<repo>/openapi.yaml` assembly-on-demand behavior is only used when the
    /// options carry no explicit spec.
    pub fn check_spec(
        &self,
        spec: &Path,
        options: &VimanamOptions,
    ) -> Result<CheckResult, AppError> {
        let mut options = options.clone();
        options.spec = Some(spec.to_path_buf());
        self.check(&options)
    }

    /// Run the `vimanam surface` hygiene check and enqueue requeue tasks.
    ///
    /// # Spec assembly on demand
    ///
    /// When no explicit `spec` is supplied, the target is
    /// `<repo>/openapi.yaml`; if that file is missing, [`App::assemble`] runs
    /// first to produce `openapi.yaml` and `evidence.json`. An explicit
    /// relative spec path resolves against the repository root and must
    /// already exist.
    ///
    /// # Capability degradation
    ///
    /// [`VimanamRunner::detect`] probes `--version` and `surface --help` on
    /// the configured binary (explicit option > `NASCA_VIMANAM_BIN` >
    /// `vimanam` on `PATH`). Capability gating is behavioral: any binary whose
    /// `surface --help` exits 0 with functional output is accepted regardless
    /// of its reported version. A missing binary, a binary without a
    /// functional `surface` subcommand, or a failed surface probe returns
    /// `Ok(CheckResult)` with [`CheckStatus::Degraded`], zero findings, and
    /// zero requeues (the CLI/MCP surfaces exit successfully and report the
    /// warning).
    ///
    /// # Errors
    ///
    /// Surface execution failures (non-zero exit, timeout, spawn error,
    /// invalid or unsupported Contract v2 JSON) return [`AppError::Check`].
    /// Spec assembly/resolution failures propagate as their usual
    /// [`AppError`] variants.
    ///
    /// # Requeue grouping
    ///
    /// One `requeue:<target_key>` task is written per distinct canonical
    /// `route:...` or `schema:...` task affected by findings. The
    /// representative finding is the first in deterministic `(kind, pointer,
    /// detail)` order; its `kind` becomes both `reason` and `hygiene_finding`,
    /// and its pointer/element-kind/expected/observed populate the payload
    /// alongside `canonical_task_id`, `canonical_kind`, and copied canonical
    /// task source spans/schema index (plus schema `source_kind`). Terminal
    /// `done`/`excluded` requeue rows are reopened to `pending` with the lease
    /// cleared; pending and claimed rows preserve status and lease.
    pub fn check(&self, options: &VimanamOptions) -> Result<CheckResult, AppError> {
        let repo_root = self
            .repo_root
            .clone()
            .ok_or(AppError::WorkspaceNotOpen { repo_root: None })?;
        self.require_store()?;
        let spec_path = match &options.spec {
            Some(spec) if spec.is_absolute() => spec.clone(),
            Some(spec) => repo_root.join(spec),
            None => repo_root.join(OPENAPI_FILENAME),
        };
        if options.spec.is_none() && !spec_path.exists() {
            self.assemble(false)?;
        }
        if !spec_path.is_file() {
            return Err(AppError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!(
                    "spec file {} does not exist or is not a regular file",
                    spec_path.display()
                ),
            )));
        }
        let runner = VimanamRunner::new(options.clone());
        let status = runner.detect();
        match status {
            VimanamStatus::Ready { version } => {
                let surface = runner.surface(&spec_path).map_err(AppError::Check)?;
                let findings = derive_hygiene_findings(&surface);
                let store_path = self.require_store()?.path().to_path_buf();
                let requeues_enqueued = enqueue_hygiene_requeues(&store_path, &findings)?;
                Ok(CheckResult {
                    status: CheckStatus::Ready,
                    version: Some(version),
                    findings,
                    requeues_enqueued,
                    spec_path,
                    file_sha256: Some(surface.file_sha256),
                })
            }
            degraded => {
                let version = degraded.version().map(str::to_owned);
                let reason = degraded
                    .degradation_reason()
                    .unwrap_or_else(|| "vimanam unavailable".to_owned());
                Ok(CheckResult {
                    status: CheckStatus::Degraded { reason },
                    version,
                    findings: Vec::new(),
                    requeues_enqueued: 0,
                    spec_path,
                    file_sha256: None,
                })
            }
        }
    }

    /// Assemble the verified fragments into `openapi.yaml` and
    /// `evidence.json` at the repository root.
    ///
    /// See [`App::assemble_into`]; the repository root (pinned at
    /// [`App::init`]/[`App::open`]) is the default output directory.
    pub fn assemble(&self, inline_evidence: bool) -> Result<AssembleResult, AppError> {
        let repo_root = self
            .repo_root
            .clone()
            .ok_or_else(|| AppError::WorkspaceNotOpen { repo_root: None })?;
        self.assemble_into(&repo_root, inline_evidence)
    }

    /// Assemble the verified fragments into `openapi.yaml` and
    /// `evidence.json` in `out_dir`.
    ///
    /// # No fabrication
    ///
    /// Every stored `verified_fragments` row contributes the **full submitted
    /// draft** (`fragment_json`, kept for audit) and its kept-element
    /// evidence (`evidence_json`). Each draft is pruned to exactly the
    /// pointers that passed the citation gate before emission, so dropped
    /// elements can never re-enter the assembled spec through the stored
    /// draft. A route whose operation or every response was dropped is
    /// omitted entirely; a schema whose declaration was dropped is omitted
    /// entirely; a request body whose inline fields were all dropped is
    /// omitted (it no longer has a representable shape).
    ///
    /// # Partial workspaces
    ///
    /// Assembling works with partial results: schema-only workspaces emit
    /// `paths: {}` plus `components.schemas`, and route-only workspaces emit
    /// `paths` with no `components` section. An empty workspace assembles to
    /// an empty (but valid) OpenAPI 3.1.0 document.
    ///
    /// # Determinism
    ///
    /// Output is deterministic ([`emit`] sorts paths, methods, schemas, and
    /// sidecar keys), so repeated assembly of the same stored fragments
    /// produces byte-identical files.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::InvalidStoredFragment`] for an unparsable stored
    /// draft/evidence document or for a stored row whose `task_id`, `kind`,
    /// or `target_key` disagrees with the parsed fragment/evidence,
    /// [`AppError::Emit`] for emission failures (dangling `$ref` target,
    /// duplicate schema/operation, conflicting security scheme, inadmissible
    /// evidence), and [`AppError::Io`] if the output files cannot be written.
    /// `openapi.yaml` and `evidence.json` are written to sibling temporary
    /// files first and committed as a pair: existing regular-file outputs are
    /// backed up to sibling temp paths, the new files are renamed in, and any
    /// failure restores the old pair. No final files are written unless
    /// emission and both renames succeed, and temporary/backup files are
    /// cleaned up on failure.
    pub fn assemble_into(
        &self,
        out_dir: &Path,
        inline_evidence: bool,
    ) -> Result<AssembleResult, AppError> {
        let store = self.require_store()?;
        let rows = store.list_verified_fragments()?;
        let mut schemas: Vec<SchemaFragment> = Vec::new();
        let mut routes: Vec<RouteFragment> = Vec::new();
        let mut evidence: Vec<PointerEvidence> = Vec::new();
        for row in &rows {
            let fragment: DraftFragment =
                serde_json::from_str(&row.fragment_json).map_err(|err| {
                    AppError::InvalidStoredFragment {
                        task_id: row.task_id.clone(),
                        reason: format!("fragment_json: {err}"),
                    }
                })?;
            let mut stored: FragmentEvidence =
                serde_json::from_str(&row.evidence_json).map_err(|err| {
                    AppError::InvalidStoredFragment {
                        task_id: row.task_id.clone(),
                        reason: format!("evidence_json: {err}"),
                    }
                })?;
            validate_stored_fragment_identity(row, &fragment, &stored)?;
            let original_kept: BTreeSet<String> = stored
                .kept
                .iter()
                .map(|kept| kept.pointer.clone())
                .collect();
            let parameter_remap = match &fragment {
                DraftFragment::Route(route) => {
                    RouteParameterRemap::from_kept(route, &original_kept)
                }
                DraftFragment::Schema(_) => RouteParameterRemap::default(),
            };
            if let DraftFragment::Route(route) = &fragment {
                let base = route_pointer(route.method.as_str(), &route.path);
                parameter_remap.remap_kept_records(&base, &mut stored.kept);
            }
            let kept_pointers: BTreeSet<String> = stored
                .kept
                .iter()
                .map(|kept| kept.pointer.clone())
                .collect();
            for kept in &stored.kept {
                let evidence_grade = parse_evidence(&kept.evidence).ok_or_else(|| {
                    AppError::InvalidStoredFragment {
                        task_id: row.task_id.clone(),
                        reason: format!("unknown evidence spelling {:?}", kept.evidence),
                    }
                })?;
                evidence.push(PointerEvidence {
                    pointer: kept.pointer.clone(),
                    evidence: evidence_grade,
                    citation: kept.citation.clone(),
                });
            }
            if let Some(pruned) =
                prune_fragment_to_kept(&fragment, &kept_pointers, &parameter_remap)
            {
                match pruned {
                    DraftFragment::Schema(schema) => schemas.push(schema),
                    DraftFragment::Route(route) => routes.push(*route),
                }
            }
        }

        let security_schemes: Vec<SecurityScheme> = routes
            .iter()
            .filter_map(|route| route.security.as_ref())
            .map(SecurityScheme::from_draft)
            .collect();
        let input = EmitInput::new(&schemas, &routes, &evidence)
            .with_security_schemes(&security_schemes)
            .with_inline_evidence(inline_evidence);
        let output = emit(&input)?;

        let path_keys: BTreeSet<&str> = routes.iter().map(|route| route.path.as_str()).collect();
        let paths = path_keys.len();
        let operations = routes.len();
        let schema_count = schemas.len();
        let evidence_elements = sidecar_element_count(&output.evidence_json)?;

        fs::create_dir_all(out_dir)?;
        let openapi_path = out_dir.join(OPENAPI_FILENAME);
        let evidence_path = out_dir.join(EVIDENCE_FILENAME);
        write_assembled_outputs(
            out_dir,
            &openapi_path,
            &evidence_path,
            &output.yaml,
            &output.evidence_json,
        )?;

        Ok(AssembleResult {
            openapi_path,
            evidence_path,
            yaml: output.yaml,
            evidence_json: output.evidence_json,
            paths,
            routes: operations,
            schemas: schema_count,
            counts: AssembleCounts {
                paths,
                operations,
                schemas: schema_count,
                evidence_elements,
            },
        })
    }

    /// Register one citation-gated fallback route and enqueue it as a
    /// pending Phase 2 route task.
    ///
    /// # Deterministic-route protection
    ///
    /// Existing routes are computed from both (a) a fresh built-in adapter
    /// discovery pass over the repository (all files, ignoring `--include`)
    /// and (b) stored `route` tasks, merged with `core::discovery` precedence
    /// (`AdapterStatic` beats `AgentRegistered`). The fallback therefore
    /// refuses to override an identical canonical `(Method, Path)` that an
    /// adapter already discovers, even if `discover` has not been run, and
    /// refuses a duplicate agent-registered route via
    /// [`RegisterRouteError::DuplicateAgentRegisteredRoute`] (re-registering
    /// is an error, not a silent upsert, and leaves the existing task
    /// untouched).
    ///
    /// # Citation gate
    ///
    /// The operation citation is checked with the full rule-5 gate anchored
    /// on `METHOD /path`; an optional handler citation is checked for rules
    /// 1–4 only. Invalid method/path, a citation failure, a deterministic
    /// override, or a duplicate agent route returns
    /// [`AppError::RegisterRoute`] before anything is enqueued.
    ///
    /// On success the task is built with [`build_route_task`] (schema index
    /// from current verified schema fragments), stored as `kind = route`,
    /// `discovery_source = agent_registered`, `status = pending`.
    pub fn register_route(
        &mut self,
        input: &RegisterRouteInput,
    ) -> Result<RegisterRouteResult, AppError> {
        let repo_root = self
            .repo_root
            .clone()
            .ok_or_else(|| AppError::WorkspaceNotOpen { repo_root: None })?;
        let transport = input.transport.unwrap_or(Transport::Http);
        let mut request = RegisterRouteRequest::parse(
            &input.method,
            &input.path,
            transport,
            input.operation_citation.clone(),
        )?;
        if let Some(handler_citation) = &input.handler_citation {
            request = request.with_handler_citation(handler_citation.clone());
        }

        // Fail fast before adapter/citation work when no workspace is open.
        self.require_store()?;

        let registry = AdapterRegistry::with_builtin_adapters();
        let discovery = registry.discover(&repo_root, &[])?;
        let mut candidates: Vec<Candidate> = discovery.candidates();
        {
            let store = self.require_store()?;
            for task in store.list_tasks(Some(TaskKind::Route), None)? {
                if let Some(candidate) = stored_route_candidate(&task) {
                    candidates.push(candidate);
                }
            }
        }
        let existing = merge_discovered(&candidates);

        let reader = CitationReader::new(&repo_root)?;
        let combined_rules = detected_anchor_rules(&repo_root);
        let rules = combined_rules.rules();
        let registered = fallback::register_route(&reader, &request, &existing, &rules)?;

        let schema_index = {
            let store = self.require_store()?;
            let fragments = store.list_verified_fragments()?;
            schema_index_from_verified_fragments(&fragments)
        };
        let route_input = RouteTaskInput {
            method: registered.candidate.key.method,
            path: registered.path.clone(),
            transport: registered.candidate.transport,
            discovery_source: registered.candidate.source,
            operation_citation: registered.operation_citation.clone(),
            handler_citation: registered.handler_citation.clone(),
            nearby_schema_spans: BTreeMap::new(),
            security: None,
            view_name: None,
        };
        let task = build_route_task(&route_input, &schema_index)?;
        let status = task.status;
        let task_id = task.id.clone();
        self.require_store_mut()?.enqueue_task(&task)?;

        Ok(RegisterRouteResult {
            task_id,
            method: route_input.method,
            path: route_input.path,
            transport: route_input.transport,
            operation_citation: route_input.operation_citation,
            handler_citation: route_input.handler_citation,
            discovery_source: route_input.discovery_source,
            status,
        })
    }

    /// Execute a probe plan, reconcile verdicts against stored fragments,
    /// persist the run, and apply evidence updates and requeues atomically.
    ///
    /// `plan` may be a path to a `nasca.probe.toml` (absolute or relative to
    /// the repository root) or an already-loaded [`ProbePlan`]. The plan is
    /// validated under `options.policy`: a non-localhost `base_url` is refused
    /// unless both `allow_remote` and `confirm_remote` are set. Plan load or
    /// validation failures (including remote refusal) return
    /// [`AppError::Probe`] and persist **no** `probe_runs` row because no
    /// validated plan/base URL exists yet.
    ///
    /// Stored verified fragments are validated and pruned before the HTTP
    /// runner starts, so a malformed stored row fails fast with
    /// [`AppError::InvalidStoredFragment`], sends no requests, and persists no
    /// probe run.
    ///
    /// On success the following commit in one SQLite transaction, with the
    /// fixture rebuilt and reconciliation run inside that `IMMEDIATE`
    /// transaction (after HTTP execution) so evidence derives from the latest
    /// committed rows even under concurrent probe runs:
    ///
    /// 1. a `probe_runs` row (inserted, then finished with the sanitized
    ///    [`ProbeRunResult::summary_json`] and timestamps from
    ///    [`format_timestamp`]/[`unix_now`]);
    /// 2. evidence upgrades applied to existing kept records only: each
    ///    update finds its `(task_id, pointer)` record in that fragment's
    ///    `evidence_json` and rewrites only the evidence grade, preserving
    ///    citation, element kind, and ordering. Targets are pruned to kept
    ///    evidence before reconciliation, so dropped elements never receive
    ///    updates; route parameters use the same compaction remap for the
    ///    fixture and its inverse when writing back. Updates whose fragment
    ///    row or pointer is absent are skipped and counted in
    ///    [`ProbeAppResult::updates_skipped`]; no new pointer is ever
    ///    appended;
    /// 3. requeue tasks, one row per unique `requeue:<target_key>`. When two
    ///    mismatches share a target, the first witness's payload is kept
    ///    deterministically (reconciliation order) and later ones are folded
    ///    into that single task. Terminal (`done`/`excluded`) rows are
    ///    reopened to `pending` with their lease cleared; existing pending or
    ///    claimed rows preserve their status and lease.
    ///
    /// A runtime preflight failure after the plan is accepted (for example a
    /// missing `[auth]` environment variable) also persists a finished
    /// `probe_runs` row whose sanitized summary carries the structured error,
    /// then returns [`AppError::ProbeRun`].
    ///
    /// Uses `std::env::var` for `[auth]` expansion; use
    /// [`App::probe_with_env`] or [`App::probe_plan_with_env`] to inject a
    /// deterministic environment lookup.
    pub fn probe<P: ProbePlanSource>(
        &mut self,
        plan: P,
        options: &ProbeOptions,
    ) -> Result<ProbeAppResult, AppError> {
        self.probe_with_env(plan, options, &|name| std::env::var(name).ok())
    }

    /// Like [`App::probe`] but with an injected environment lookup for
    /// `[auth]` `${ENV_VAR}` expansion.
    pub fn probe_with_env<P: ProbePlanSource>(
        &mut self,
        plan: P,
        options: &ProbeOptions,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<ProbeAppResult, AppError> {
        let repo_root = self
            .repo_root
            .clone()
            .ok_or(AppError::WorkspaceNotOpen { repo_root: None })?;
        self.require_store_mut()?;
        let plan = plan
            .load_probe_plan(&repo_root, options.policy)
            .map_err(AppError::Probe)?;
        self.probe_plan_with_env(&plan, options, env)
    }

    /// Execute an already-loaded [`ProbePlan`] using `std::env::var` for
    /// `[auth]` expansion.
    pub fn probe_plan(
        &mut self,
        plan: &ProbePlan,
        options: &ProbeOptions,
    ) -> Result<ProbeAppResult, AppError> {
        self.probe_with_env(plan, options, &|name| std::env::var(name).ok())
    }

    /// Execute an already-loaded [`ProbePlan`] with an injected environment
    /// lookup for `[auth]` expansion.
    pub fn probe_plan_with_env(
        &mut self,
        plan: &ProbePlan,
        options: &ProbeOptions,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<ProbeAppResult, AppError> {
        self.require_store()?;
        validate_base_url(plan.base_url(), options.policy).map_err(AppError::Probe)?;

        // Validate and prune stored fragments before any HTTP request so a
        // malformed stored row fails fast with InvalidStoredFragment and
        // sends no live traffic (and persists no probe_runs row).
        {
            let fragments = self.require_store()?.list_verified_fragments()?;
            let _ = build_probe_fixture(&fragments)?;
        }

        let started_at = format_timestamp(unix_now());
        let runner = ProbeRunner::new(options.run.clone());
        let run = match runner.run(plan, env) {
            Ok(run) => run,
            Err(err) => {
                let summary_json = probe_failure_summary_json(plan, &err)?;
                let finished_at = format_timestamp(unix_now());
                let base_url = plan.base_url().to_owned();
                let store = self.require_store_mut()?;
                store.with_transaction(|tx| {
                    let probe_run = ProbeRun {
                        id: None,
                        base_url: base_url.clone(),
                        started_at: started_at.clone(),
                        finished_at: None,
                        summary_json: None,
                    };
                    let id = tx.insert_probe_run(&probe_run)?;
                    if !tx.finish_probe_run(id, &finished_at, Some(&summary_json))? {
                        return Err(StoreError::InvalidValue(format!(
                            "probe run {id} disappeared during finish"
                        )));
                    }
                    Ok(())
                })?;
                return Err(AppError::ProbeRun(err));
            }
        };

        let summary = run.summary();
        let summary_json = run.summary_json()?;
        let finished_at = format_timestamp(unix_now());
        let base_url = run.base_url.clone();
        let mut fixture_error: Option<AppError> = None;
        let store = self.require_store_mut()?;
        let outcome = store.with_transaction(|tx| {
            // Rebuild the fixture and reconcile inside the IMMEDIATE
            // transaction so evidence updates derive from the latest committed
            // evidence rather than a pre-HTTP snapshot that a concurrent probe
            // run may have advanced.
            let fragments = tx.list_verified_fragments()?;
            let fixture = match build_probe_fixture(&fragments) {
                Ok(fixture) => fixture,
                Err(err) => {
                    fixture_error = Some(err);
                    return Ok(None);
                }
            };
            let ProbeFixture {
                routes,
                schemas,
                existing,
            } = fixture;
            let schema_map: BTreeMap<String, &SchemaFragment> = schemas
                .iter()
                .map(|(name, schema)| (name.clone(), schema))
                .collect();
            let mut targets: Vec<ProbeTarget<'_>> = Vec::new();
            for step in plan.steps() {
                if let Some((task_id, route)) = routes.iter().find(|(task_id, route)| {
                    // Route-only match: never use the step-name shortcut when
                    // selecting a stored route, or the first route would match
                    // every step with the same name.
                    ProbeTarget {
                        step_name: &step.name,
                        route_task_id: task_id.as_str(),
                        route,
                        schemas: BTreeMap::new(),
                    }
                    .matches_route(step.method.as_str(), &step.path)
                }) {
                    targets.push(ProbeTarget {
                        step_name: &step.name,
                        route_task_id: task_id.as_str(),
                        route,
                        schemas: schema_map.clone(),
                    });
                }
            }
            let reconciliation = reconcile_run(&run, &targets, &existing);
            let probe_run = ProbeRun {
                id: None,
                base_url: base_url.clone(),
                started_at: started_at.clone(),
                finished_at: None,
                summary_json: None,
            };
            let probe_run_id = tx.insert_probe_run(&probe_run)?;
            let (updates_applied, updates_skipped) =
                apply_probe_updates_tx(tx, &reconciliation.updates, &finished_at)?;
            let requeues_enqueued = enqueue_probe_requeues_tx(tx, &reconciliation.requeues)?;
            if !tx.finish_probe_run(probe_run_id, &finished_at, Some(&summary_json))? {
                return Err(StoreError::InvalidValue(format!(
                    "probe run {probe_run_id} disappeared during finish"
                )));
            }
            Ok(Some((
                probe_run_id,
                updates_applied,
                updates_skipped,
                requeues_enqueued,
                reconciliation.confirmed,
                reconciliation.mismatched,
                reconciliation.skipped,
            )))
        })?;
        let Some((
            probe_run_id,
            updates_applied,
            updates_skipped,
            requeues_enqueued,
            confirmed,
            mismatched,
            skipped,
        )) = outcome
        else {
            return Err(fixture_error.unwrap_or_else(|| {
                AppError::Store(StoreError::InvalidValue(
                    "probe fixture reconciliation aborted without an error".to_owned(),
                ))
            }));
        };

        Ok(ProbeAppResult {
            probe_run_id,
            steps: summary.steps,
            confirmed,
            mismatched,
            skipped,
            updates_applied,
            updates_skipped,
            requeues_enqueued,
            base_url,
        })
    }

    /// Compute the workspace scorecard from `state.db`.
    ///
    /// Works on an empty workspace (all counts zero). Breakdowns use
    /// `BTreeMap` keys so JSON and human output are deterministic; rates are
    /// serialized as exact integer counts plus rounded basis points (no
    /// floating-point NaN/infinity). See [`Report`] for each section.
    pub fn report(&self) -> Result<Report, AppError> {
        let store = self.require_store()?;
        let tasks = store.list_tasks(None, None)?;
        let drops = store.list_drops()?;
        let fragments = store.list_verified_fragments()?;
        let probe_runs = store.list_probe_runs()?;
        let kept_total = store.count_kept_elements()?;

        let mut coverage = RouteCoverage {
            total: 0,
            done: 0,
            pending: 0,
            claimed: 0,
            excluded: 0,
            excluded_reasons: BTreeMap::new(),
        };
        let mut hygiene = HygieneStats {
            requeue_tasks: 0,
            pending: 0,
            claimed: 0,
            done: 0,
            excluded: 0,
            by_reason: BTreeMap::new(),
            hygiene_findings: 0,
            by_hygiene_finding: BTreeMap::new(),
        };
        for task in &tasks {
            let is_route_exclusion = task.kind == TaskKind::Requeue
                && task.status == TaskStatus::Excluded
                && task.id.starts_with("exclude:");
            if is_route_exclusion {
                // Adapter route exclusions are route coverage, not hygiene work.
                coverage.excluded += 1;
                let reason = task_requeue_reason(task).unwrap_or_else(|| "unknown".to_owned());
                *coverage.excluded_reasons.entry(reason).or_default() += 1;
                continue;
            }
            match task.kind {
                TaskKind::Schema => {}
                TaskKind::Route => match task.status {
                    TaskStatus::Done => coverage.done += 1,
                    TaskStatus::Pending => coverage.pending += 1,
                    TaskStatus::Claimed => coverage.claimed += 1,
                    TaskStatus::Excluded => {
                        coverage.excluded += 1;
                        let reason =
                            task_requeue_reason(task).unwrap_or_else(|| "unknown".to_owned());
                        *coverage.excluded_reasons.entry(reason).or_default() += 1;
                    }
                },
                TaskKind::Requeue => {
                    hygiene.requeue_tasks += 1;
                    match task.status {
                        TaskStatus::Done => hygiene.done += 1,
                        TaskStatus::Pending => hygiene.pending += 1,
                        TaskStatus::Claimed => hygiene.claimed += 1,
                        TaskStatus::Excluded => hygiene.excluded += 1,
                    }
                    if let Some(payload) = task_requeue_payload(task) {
                        *hygiene.by_reason.entry(payload.reason).or_default() += 1;
                        if let Some(finding) = payload.hygiene_finding {
                            hygiene.hygiene_findings += 1;
                            *hygiene.by_hygiene_finding.entry(finding).or_default() += 1;
                        }
                    }
                }
            }
        }
        coverage.total = coverage.done + coverage.pending + coverage.claimed + coverage.excluded;

        let mut by_element_kind = BTreeMap::new();
        let mut by_drop_reason = BTreeMap::new();
        for drop in &drops {
            *by_element_kind
                .entry(drop.element_kind.clone())
                .or_default() += 1;
            *by_drop_reason.entry(drop.drop_reason.clone()).or_default() += 1;
        }
        let dropped = drops.len();
        let proposed = kept_total + dropped;
        let drop_rate = DropRate {
            dropped,
            kept: kept_total,
            proposed,
            rate: Rate::from_counts(dropped, proposed),
            by_element_kind,
            by_drop_reason,
        };

        let mut evidence_mix = EvidenceMix {
            total: 0,
            static_count: 0,
            cited: 0,
            inferred: 0,
            observed: 0,
        };
        for row in &fragments {
            let evidence: FragmentEvidence =
                serde_json::from_str(&row.evidence_json).map_err(|err| {
                    AppError::InvalidStoredFragment {
                        task_id: row.task_id.clone(),
                        reason: format!("evidence_json: {err}"),
                    }
                })?;
            for kept in &evidence.kept {
                let grade = parse_evidence(&kept.evidence).ok_or_else(|| {
                    AppError::InvalidStoredFragment {
                        task_id: row.task_id.clone(),
                        reason: format!("unknown evidence spelling {:?}", kept.evidence),
                    }
                })?;
                evidence_mix.total += 1;
                match grade {
                    Evidence::Static => evidence_mix.static_count += 1,
                    Evidence::Cited => evidence_mix.cited += 1,
                    Evidence::Inferred => evidence_mix.inferred += 1,
                    Evidence::Observed(_) => evidence_mix.observed += 1,
                }
            }
        }

        let mut probe_entries = Vec::with_capacity(probe_runs.len());
        let mut finished = 0usize;
        for run in &probe_runs {
            if run.finished_at.is_some() {
                finished += 1;
            }
            let summary = run.summary_json.as_deref().map(|raw| {
                serde_json::from_str::<serde_json::Value>(raw)
                    .unwrap_or_else(|_| serde_json::Value::String(raw.to_owned()))
            });
            probe_entries.push(ProbeRunReport {
                id: run.id,
                base_url: run.base_url.clone(),
                started_at: run.started_at.clone(),
                finished_at: run.finished_at.clone(),
                summary,
            });
        }
        let runs = probe_entries.len();
        let probes = ProbeStats {
            runs,
            finished,
            unfinished: runs - finished,
            entries: probe_entries,
        };

        Ok(Report {
            route_coverage: coverage,
            drop_rate,
            evidence_mix,
            hygiene,
            probes,
        })
    }
}

fn stored_route_candidate(task: &Task) -> Option<Candidate> {
    let parsed = task
        .payload_json
        .as_deref()
        .and_then(|raw| TaskPayload::from_json(raw).ok())
        .and_then(|payload| match payload {
            TaskPayload::Route(route) => Some((
                route.method,
                route.path,
                route.transport,
                route.discovery_source,
            )),
            _ => None,
        });
    let (method, path, transport, source) = match parsed {
        Some(values) => values,
        None => {
            let (method_text, path) = task.target_key.split_once(' ')?;
            let method = Method::parse(method_text).ok()?;
            let transport = task
                .transport
                .as_deref()
                .and_then(|value| Transport::parse(value).ok())
                .unwrap_or(Transport::Http);
            let source = DiscoverySource::parse(task.discovery_source.as_deref()?).ok()?;
            (method, path.to_owned(), transport, source)
        }
    };
    Some(Candidate {
        key: route_key(method, &path),
        source,
        transport,
    })
}

fn task_requeue_payload(task: &Task) -> Option<RequeuePayload> {
    let raw = task.payload_json.as_deref()?;
    match TaskPayload::from_json(raw).ok()? {
        TaskPayload::Requeue(payload) => Some(payload),
        _ => None,
    }
}

fn task_requeue_reason(task: &Task) -> Option<String> {
    task_requeue_payload(task).map(|payload| payload.reason)
}

/// Anchor tables for the built-in adapters that detect `repo_root`.
///
/// A repository no built-in adapter detects yields
/// [`CombinedAnchorRules::default`] (the empty fail-closed policy): framework
/// status-symbol and implicit-200 anchors cannot match, while
/// framework-independent anchors (operation declarations, identifiers,
/// security guards, explicit numeric status codes) still work.
fn detected_anchor_rules(repo_root: &Path) -> CombinedAnchorRules {
    AdapterRegistry::with_builtin_adapters().detected_anchor_rules(repo_root)
}

fn sidecar_element_count(evidence_json: &str) -> Result<usize, AppError> {
    #[derive(Deserialize)]
    struct Sidecar {
        elements: BTreeMap<String, serde_json::Value>,
    }
    let sidecar: Sidecar = serde_json::from_str(evidence_json)?;
    Ok(sidecar.elements.len())
}

/// Output filename of the assembled OpenAPI 3.1.0 document.
pub const OPENAPI_FILENAME: &str = "openapi.yaml";

/// Output filename of the assembled JSON Pointer evidence sidecar.
pub const EVIDENCE_FILENAME: &str = "evidence.json";

/// One kept element persisted in a verified fragment's `evidence_json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptElementRecord {
    /// Canonical RFC 6901 pointer spelling (see [`crate::io::pointer`]).
    pub pointer: String,
    /// Stable model spelling of the element kind (`operation`, `param`,
    /// `requestField`, `responseField`, `statusCode`, `header`, `security`,
    /// `description`).
    pub element_kind: String,
    /// Evidence grade spelling (`inferred`, `cited`, `static`,
    /// `observed:<n>`).
    pub evidence: String,
    /// Verified citation provenance, when the element carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
}

impl KeptElementRecord {
    fn from_verified(element: &VerifiedElement) -> Self {
        Self {
            pointer: element.pointer.clone(),
            element_kind: element.element_kind.as_str().to_owned(),
            evidence: element.evidence.as_str(),
            citation: element.citation.clone(),
        }
    }
}

/// One dropped element reported by [`SubmitResult`] and appended to `drops`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropSummary {
    /// Canonical RFC 6901 pointer spelling of the dropped element.
    pub pointer: String,
    /// Stable model spelling of the element kind.
    pub element_kind: String,
    /// Exact core [`DropReason`] spelling (`fileMissing`, `rangeInvalid`,
    /// `spanTooWide`, `snippetMismatch`, `anchorMismatch`).
    pub drop_reason: String,
    /// Rejected citation, when the element was cited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
}

impl DropSummary {
    fn from_dropped(dropped: &DroppedElement) -> Self {
        Self {
            pointer: dropped.pointer.clone(),
            element_kind: dropped.element_kind.as_str().to_owned(),
            drop_reason: dropped.drop_reason.as_str().to_owned(),
            citation: dropped.citation.clone(),
        }
    }
}

/// `evidence_json` document stored alongside a verified fragment.
///
/// Keeps the verified (kept) elements of one submission: canonical pointer,
/// element kind, evidence grade, and citation. Assembly reads it back into
/// [`PointerEvidence`] and uses the pointer set to prune dropped elements out
/// of the stored draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FragmentEvidence {
    /// Owning task id.
    pub task_id: String,
    /// Fragment kind (`schema` or `route`).
    pub kind: String,
    /// Canonical target key.
    pub target_key: String,
    /// Kept elements in verification order.
    pub kept: Vec<KeptElementRecord>,
}

/// Structured result of [`App::submit`] / [`App::submit_fragment`].
///
/// Accounting conservation: `proposed == kept + dropped` (field `proposed`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitResult {
    /// Canonical task id the fragment answers (`schema:<name>` or
    /// `route:<METHOD> <path>`).
    pub task_id: String,
    /// Claim id under which the submission completed its task.
    pub claim_id: String,
    /// Fragment kind.
    pub kind: FragmentKind,
    /// Canonical target key.
    pub target_key: String,
    /// Total number of proposed elements (`kept + dropped`).
    pub proposed: usize,
    /// Number of kept elements stored in the verified fragment.
    pub kept: usize,
    /// Number of dropped elements appended to `drops`.
    pub dropped: usize,
    /// Status of the submitted task after this submission: `"done"` when
    /// `dropped == 0` (the lease completed), or `"claimed"` when
    /// `dropped > 0` (the task stays claimed under the same `claim_id` and
    /// lease so a corrected fragment can be resubmitted; the partial
    /// verified fragment and drops were still stored).
    pub task_status: String,
    /// Kept elements with their pointer, kind, evidence grade, and citation.
    pub kept_elements: Vec<KeptElementRecord>,
    /// Dropped elements with their pointer, kind, exact reason, and citation.
    pub drops: Vec<DropSummary>,
}

/// Counts describing one assembled OpenAPI document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AssembleCounts {
    /// Distinct OpenAPI path keys emitted.
    pub paths: usize,
    /// Operation fragments emitted.
    pub operations: usize,
    /// Component schemas emitted.
    pub schemas: usize,
    /// Evidence sidecar element entries emitted.
    pub evidence_elements: usize,
}

/// Structured result of [`App::assemble`] / [`App::assemble_into`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssembleResult {
    /// Path of the written `openapi.yaml`.
    pub openapi_path: PathBuf,
    /// Path of the written `evidence.json` sidecar.
    pub evidence_path: PathBuf,
    /// Rendered OpenAPI 3.1.0 YAML (identical to the written file).
    pub yaml: String,
    /// Rendered evidence sidecar JSON (identical to the written file).
    pub evidence_json: String,
    /// Number of distinct OpenAPI path keys emitted.
    pub paths: usize,
    /// Number of operation fragments emitted.
    pub routes: usize,
    /// Number of schema fragments emitted.
    pub schemas: usize,
    /// Detailed emission counts.
    pub counts: AssembleCounts,
}

/// One element proposed to the citation gate for a fragment submission.
enum ProposedElement {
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

fn stored_schema_source_kind_and_metadata(
    task: &Task,
) -> Result<(SourceKind, BTreeMap<String, AdapterProperty>), AppError> {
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
            Ok((schema.source_kind, schema.source_spans.property_metadata))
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

fn build_proposed_elements(
    fragment: &DraftFragment,
    schema_source_kind: Option<SourceKind>,
    schema_property_metadata: &BTreeMap<String, AdapterProperty>,
) -> Vec<ProposedElement> {
    let task_id = fragment.task_id().to_owned();
    let elements = flatten_fragment(fragment);
    let mut proposed = Vec::with_capacity(elements.len());
    match fragment {
        DraftFragment::Schema(schema) => {
            let source_kind = schema_source_kind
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
                            schema_property_metadata,
                        )
                        .unwrap_or_else(|| anchor_identifier_from_pointer(&element.pointer));
                        let citation = element
                            .citation
                            .expect("flattened schema structural element is cited");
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
            let base = route_pointer(route.method.as_str(), &route.path);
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
                        let name = index
                            .ok()
                            .and_then(|index| route.parameters.get(index))
                            .map(|parameter| parameter.name.clone())
                            .unwrap_or_default();
                        proposed.push(ProposedElement::Gated(ElementRequest::new(
                            task_id.clone(),
                            ElementKind::Param,
                            pointer,
                            SourceKind::LlmDraft,
                            citation,
                            AnchorTarget::identifier(name),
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
                                // Inline body: no single identifier anchor;
                                // its fields are anchored individually.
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
                        proposed.push(ProposedElement::Gated(ElementRequest::new(
                            task_id.clone(),
                            ElementKind::Header,
                            pointer.clone(),
                            SourceKind::LlmDraft,
                            citation,
                            AnchorTarget::identifier(anchor_identifier_from_pointer(&pointer)),
                        )));
                    }
                    ElementKind::ResponseField => {
                        proposed.push(ProposedElement::Gated(ElementRequest::new(
                            task_id.clone(),
                            ElementKind::ResponseField,
                            pointer.clone(),
                            SourceKind::LlmDraft,
                            citation,
                            AnchorTarget::identifier(anchor_identifier_from_pointer(&pointer)),
                        )));
                    }
                    ElementKind::Security => {
                        proposed.push(ProposedElement::Gated(ElementRequest::new(
                            task_id.clone(),
                            ElementKind::Security,
                            pointer,
                            SourceKind::LlmDraft,
                            citation,
                            AnchorTarget::security(),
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
fn verify_proposed_elements(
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
                    ElementResult::Kept(kept_element) => kept.push(kept_element),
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

fn last_pointer_token(pointer: &str) -> &str {
    pointer.rsplit('/').next().unwrap_or("")
}

fn parent_pointer(pointer: &str) -> Option<&str> {
    pointer
        .rsplit_once('/')
        .map(|(parent, _)| parent)
        .filter(|parent| !parent.is_empty())
}

/// Identifier anchor for a schema-level property pointer when the claimed
/// schema task payload carries typed property metadata.
///
/// Looks up only direct top-level properties (or their array `/items` chain):
/// the pointer must be `/components/schemas/{escaped_name}/properties/{wire}`
/// optionally followed by one or more `/items` tokens. Nested inline fields
/// keep their own wire/name token anchoring because property metadata is
/// flat per top-level property. Returns `Some(rust_name)` only when the
/// metadata exists and `rust_name != wire_name`; equal names fall through to
/// the pointer-derived identifier identically.
fn schema_property_anchor_identifier(
    pointer: &str,
    schema_name: &str,
    property_metadata: &BTreeMap<String, AdapterProperty>,
) -> Option<String> {
    let prefix = append_token(&schema_pointer(schema_name), "properties");
    let rest = pointer.strip_prefix(&prefix)?.strip_prefix('/')?;
    let mut tokens = rest.split('/');
    let wire_token = tokens.next()?;
    if wire_token.is_empty() || !tokens.all(|token| token == "items") {
        return None;
    }
    let wire_name = unescape_token(wire_token).ok()?;
    let property = property_metadata.get(&wire_name)?;
    if property.rust_name.is_empty() || property.rust_name == wire_name {
        return None;
    }
    Some(property.rust_name.clone())
}

/// Identifier anchor for a pointer-derived element: the last reference token,
/// walking back over trailing `/items` array markers (including multi-
/// dimensional arrays). A token named `items` directly beneath `properties`,
/// `schemas`, `headers`, `responses`, `parameters`, or `securitySchemes` is a
/// real property/schema/header name, not an array marker.
fn anchor_identifier_from_pointer(pointer: &str) -> String {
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

fn parse_exact_status_code(status: &str) -> Option<u16> {
    if status.len() != 3 || !status.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    status
        .parse::<u16>()
        .ok()
        .filter(|code| (100..=599).contains(code))
}

fn parse_evidence(value: &str) -> Option<Evidence> {
    match value {
        "inferred" => Some(Evidence::Inferred),
        "cited" => Some(Evidence::Cited),
        "static" => Some(Evidence::Static),
        _ => value
            .strip_prefix("observed:")
            .and_then(|count| count.parse::<u32>().ok())
            .map(Evidence::Observed),
    }
}

/// Build a sanitized summary for a probe run that failed before any HTTP
/// request (for example a missing `[auth]` environment variable). Never
/// includes expanded auth values or response data.
fn probe_failure_summary_json(plan: &ProbePlan, error: &ProbeRunError) -> Result<String, AppError> {
    let value = serde_json::json!({
        "base_url": plan.base_url(),
        "auth_configured": plan.auth().is_some(),
        "steps": [],
        "all_statuses_matched": false,
        "has_errors": true,
        "error": error,
    });
    Ok(serde_json::to_string(&value)?)
}

/// Pruned, parseable fragment state used by a probe run.
struct ProbeFixture {
    routes: Vec<(String, RouteFragment)>,
    schemas: BTreeMap<String, SchemaFragment>,
    existing: ExistingEvidence,
}

/// Load, validate, and prune stored verified fragments for probing.
///
/// Every stored row is parsed and validated exactly like assembly does,
/// pruned to its kept pointer set (compacting route parameters with the same
/// remap), and its kept evidence grades populate [`ExistingEvidence`].
/// Dropped elements are excluded from the pruned drafts so reconciliation
/// cannot upgrade them.
fn build_probe_fixture(fragments: &[VerifiedFragment]) -> Result<ProbeFixture, AppError> {
    let mut routes = Vec::new();
    let mut schemas = BTreeMap::new();
    let mut existing = ExistingEvidence::new();
    for row in fragments {
        let fragment: DraftFragment = serde_json::from_str(&row.fragment_json).map_err(|err| {
            AppError::InvalidStoredFragment {
                task_id: row.task_id.clone(),
                reason: format!("fragment_json: {err}"),
            }
        })?;
        let stored: FragmentEvidence = serde_json::from_str(&row.evidence_json).map_err(|err| {
            AppError::InvalidStoredFragment {
                task_id: row.task_id.clone(),
                reason: format!("evidence_json: {err}"),
            }
        })?;
        validate_stored_fragment_identity(row, &fragment, &stored)?;
        let original_kept: BTreeSet<String> = stored
            .kept
            .iter()
            .map(|kept| kept.pointer.clone())
            .collect();
        let (route_base, parameter_remap) = match &fragment {
            DraftFragment::Route(route) => (
                Some(route_pointer(route.method.as_str(), &route.path)),
                RouteParameterRemap::from_kept(route, &original_kept),
            ),
            DraftFragment::Schema(_) => (None, RouteParameterRemap::default()),
        };
        for kept in &stored.kept {
            let grade =
                parse_evidence(&kept.evidence).ok_or_else(|| AppError::InvalidStoredFragment {
                    task_id: row.task_id.clone(),
                    reason: format!("unknown evidence spelling {:?}", kept.evidence),
                })?;
            // Key existing evidence in the pruned/compacted pointer space used
            // by the fixture, matching the same route-parameter remap as the
            // pruned draft and kept-pointer set.
            let pointer = match &route_base {
                Some(base) => parameter_remap.remap_pointer(base, &kept.pointer),
                None => kept.pointer.clone(),
            };
            existing.insert(pointer, grade);
        }
        let kept_for_prune: BTreeSet<String> = match &route_base {
            Some(base) => original_kept
                .iter()
                .map(|pointer| parameter_remap.remap_pointer(base, pointer))
                .collect(),
            None => original_kept,
        };
        if let Some(pruned) = prune_fragment_to_kept(&fragment, &kept_for_prune, &parameter_remap) {
            match pruned {
                DraftFragment::Schema(schema) => {
                    schemas.insert(schema.name.clone(), schema);
                }
                DraftFragment::Route(route) => {
                    routes.push((row.task_id.clone(), *route));
                }
            }
        }
    }
    Ok(ProbeFixture {
        routes,
        schemas,
        existing,
    })
}

/// Apply one evidence update to a stored kept-record list.
///
/// Updates only the matching pointer's evidence grade; citation, element
/// kind, and record ordering are preserved. Returns `false` when the pointer
/// is absent (never appends a new pointer).
#[cfg(test)]
fn apply_evidence_update(evidence: &mut FragmentEvidence, update: &EvidenceUpdate) -> bool {
    apply_evidence_update_at(evidence, &update.pointer, update)
}

fn apply_evidence_update_at(
    evidence: &mut FragmentEvidence,
    pointer: &str,
    update: &EvidenceUpdate,
) -> bool {
    let Some(record) = evidence
        .kept
        .iter_mut()
        .find(|record| record.pointer == pointer)
    else {
        return false;
    };
    record.evidence = update.evidence.clone();
    true
}

/// Apply reconciliation evidence updates inside a transaction.
///
/// Groups updates by owning task id so each touched fragment row is read,
/// updated once, and written back with the transaction. Missing fragment rows
/// and pointers absent from that row's kept records are skipped and counted.
fn apply_probe_updates_tx(
    tx: &mut StoreTx<'_>,
    updates: &[EvidenceUpdate],
    timestamp: &str,
) -> Result<(usize, usize), StoreError> {
    let mut grouped: BTreeMap<&str, Vec<&EvidenceUpdate>> = BTreeMap::new();
    for update in updates {
        grouped
            .entry(update.task_id.as_str())
            .or_default()
            .push(update);
    }
    let mut applied = 0usize;
    let mut skipped = 0usize;
    for (task_id, group) in grouped {
        let Some(mut row) = tx.get_verified_fragment(task_id)? else {
            skipped += group.len();
            continue;
        };
        let mut evidence: FragmentEvidence =
            serde_json::from_str(&row.evidence_json).map_err(|err| {
                StoreError::InvalidValue(format!(
                    "invalid stored fragment evidence_json for task {task_id:?}: {err}"
                ))
            })?;
        let fragment: DraftFragment = serde_json::from_str(&row.fragment_json).map_err(|err| {
            StoreError::InvalidValue(format!(
                "invalid stored fragment_json for task {task_id:?}: {err}"
            ))
        })?;
        let original_kept: BTreeSet<String> = evidence
            .kept
            .iter()
            .map(|record| record.pointer.clone())
            .collect();
        let inverse_remap = match &fragment {
            DraftFragment::Route(route) => Some((
                route_pointer(route.method.as_str(), &route.path),
                RouteParameterRemap::from_kept(route, &original_kept),
            )),
            DraftFragment::Schema(_) => None,
        };
        let mut changed = false;
        for update in group {
            // Probe updates are addressed in the pruned/compacted fixture
            // pointer space; map route-parameter pointers back to the stored
            // draft's original parameter index before matching the kept row.
            let pointer = match &inverse_remap {
                Some((base, remap)) => remap.unmap_pointer(base, &update.pointer),
                None => update.pointer.clone(),
            };
            if apply_evidence_update_at(&mut evidence, &pointer, update) {
                applied += 1;
                changed = true;
            } else {
                skipped += 1;
            }
        }
        if changed {
            row.evidence_json = serde_json::to_string(&evidence).map_err(|err| {
                StoreError::InvalidValue(format!(
                    "failed to serialize evidence_json for task {task_id:?}: {err}"
                ))
            })?;
            row.updated_at = timestamp.to_owned();
            tx.upsert_verified_fragment(&row)?;
        }
    }
    Ok((applied, skipped))
}

/// Enqueue one pending requeue task per unique `requeue:<target_key>` inside
/// a transaction.
///
/// Later mismatches for the same target are folded into the first witness's
/// payload (deterministic first-wins merge). Terminal (`done`/`excluded`)
/// requeue rows are reopened to `pending` with their lease cleared, while an
/// existing pending or claimed row keeps its status and lease. When the owning
/// canonical task row is resolvable its discovery source, transport, source
/// spans, schema index, and (for schema tasks) `source_kind` are copied into
/// the requeue payload/row.
fn enqueue_probe_requeues_tx(
    tx: &mut StoreTx<'_>,
    requeues: &[ProbeRequeue],
) -> Result<usize, StoreError> {
    let mut seen = BTreeSet::new();
    let mut enqueued = 0usize;
    for requeue in requeues {
        let task_id = requeue.requeue_task_id();
        if !seen.insert(task_id.clone()) {
            continue;
        }
        let mut payload = RequeuePayload::from_probe_requeue(requeue);
        let mut discovery_source = None;
        let mut transport = None;
        if let Some(canonical) = tx.get_task(&requeue.task_id)? {
            discovery_source = canonical.discovery_source.clone();
            transport = canonical.transport.clone();
            if let Some(raw) = canonical.payload_json.as_deref()
                && let Ok(parsed) = TaskPayload::from_json(raw)
            {
                if let TaskPayload::Schema(schema) = &parsed {
                    payload = payload.with_source_kind(schema.source_kind);
                }
                payload.source_spans = parsed.source_spans().clone();
                payload.schema_index = parsed.schema_index().to_vec();
            }
        }
        let payload_json = TaskPayload::Requeue(payload.clone())
            .to_json()
            .map_err(|err| StoreError::InvalidValue(err.to_string()))?;
        let mut task = Task::pending(task_id, TaskKind::Requeue, payload.target_key.clone());
        task.transport = transport;
        task.discovery_source = discovery_source;
        task.payload_json = Some(payload_json);
        tx.enqueue_requeue_task(&task)?;
        enqueued += 1;
    }
    Ok(enqueued)
}

/// Open a short-lived writable connection to the same workspace database and
/// enqueue hygiene requeue tasks inside one transaction.
fn enqueue_hygiene_requeues(
    store_path: &Path,
    findings: &[HygieneFinding],
) -> Result<usize, StoreError> {
    if findings.is_empty() {
        return Ok(0);
    }
    let mut store = Store::open(store_path)?;
    store.with_transaction(|tx| enqueue_hygiene_requeues_tx(tx, findings))
}

/// Enqueue one `requeue:<target_key>` task per distinct canonical task
/// affected by `findings` inside a transaction.
///
/// Findings for a task are sorted deterministically by `(kind, pointer,
/// element_kind, detail)`; the first is the representative. Its `kind` is
/// used as both `reason` and `hygiene_finding`. Existing terminal
/// (`done`/`excluded`) rows are reopened to `pending` with their lease
/// cleared, while pending/claimed rows preserve status and lease through
/// [`StoreTx::enqueue_requeue_task`].
fn enqueue_hygiene_requeues_tx(
    tx: &mut StoreTx<'_>,
    findings: &[HygieneFinding],
) -> Result<usize, StoreError> {
    let mut grouped: BTreeMap<&str, Vec<&HygieneFinding>> = BTreeMap::new();
    for finding in findings {
        grouped
            .entry(finding.task_id.as_str())
            .or_default()
            .push(finding);
    }
    let mut enqueued = 0usize;
    for (task_id, mut group) in grouped {
        group.sort_by(|left, right| {
            left.kind
                .cmp(&right.kind)
                .then_with(|| left.pointer.cmp(&right.pointer))
                .then_with(|| left.element_kind.cmp(&right.element_kind))
                .then_with(|| left.detail.cmp(&right.detail))
        });
        let representative = group[0];
        let target_key = representative.target_key.clone();
        let requeue_task_id = format!("requeue:{target_key}");
        let canonical_kind = task_id
            .split_once(':')
            .and_then(|(prefix, _)| match prefix {
                "route" => Some(TaskKind::Route.as_str()),
                "schema" => Some(TaskKind::Schema.as_str()),
                _ => None,
            })
            .map(str::to_owned);
        let mut payload = RequeuePayload::new(
            requeue_task_id.clone(),
            target_key.clone(),
            representative.kind.clone(),
        );
        payload.http_status = None;
        payload.response_json = None;
        payload.pointer = Some(representative.pointer.clone());
        payload.element_kind = Some(representative.element_kind.clone());
        payload.expected = representative.expected.clone();
        payload.observed = representative.observed.clone();
        payload.canonical_task_id = Some(task_id.to_owned());
        payload.canonical_kind = canonical_kind;
        payload.hygiene_finding = Some(representative.kind.clone());
        let mut discovery_source = None;
        let mut transport = None;
        if let Some(canonical) = tx.get_task(task_id)? {
            discovery_source = canonical.discovery_source.clone();
            transport = canonical.transport.clone();
            if let Some(raw) = canonical.payload_json.as_deref()
                && let Ok(parsed) = TaskPayload::from_json(raw)
            {
                if let TaskPayload::Schema(schema) = &parsed {
                    payload = payload.with_source_kind(schema.source_kind);
                }
                payload.source_spans = parsed.source_spans().clone();
                payload.schema_index = parsed.schema_index().to_vec();
            }
        }
        let payload_json = TaskPayload::Requeue(payload)
            .to_json()
            .map_err(|err| StoreError::InvalidValue(err.to_string()))?;
        let mut task = Task::pending(requeue_task_id, TaskKind::Requeue, target_key);
        task.transport = transport;
        task.discovery_source = discovery_source;
        task.payload_json = Some(payload_json);
        tx.enqueue_requeue_task(&task)?;
        enqueued += 1;
    }
    Ok(enqueued)
}

/// Validate that a stored `verified_fragments` row's metadata agrees with
/// its parsed draft fragment and evidence document before assembly uses it.
fn validate_stored_fragment_identity(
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

/// Old-index to compacted-new-index map for surviving route parameters.
#[derive(Debug, Clone, Default)]
struct RouteParameterRemap {
    old_to_new: BTreeMap<usize, usize>,
}

impl RouteParameterRemap {
    fn from_kept(route: &RouteFragment, kept: &BTreeSet<String>) -> Self {
        let base = route_pointer(route.method.as_str(), &route.path);
        let params_base = append_token(&base, "parameters");
        let mut old_to_new = BTreeMap::new();
        let mut next = 0usize;
        for old_index in 0..route.parameters.len() {
            let pointer = append_token(&params_base, &old_index.to_string());
            if kept.contains(&pointer) {
                old_to_new.insert(old_index, next);
                next += 1;
            }
        }
        Self { old_to_new }
    }

    fn new_index(&self, old_index: usize) -> Option<usize> {
        self.old_to_new.get(&old_index).copied()
    }

    fn old_index(&self, new_index: usize) -> Option<usize> {
        self.old_to_new
            .iter()
            .find_map(|(old_index, candidate)| (*candidate == new_index).then_some(*old_index))
    }

    fn remap_pointer(&self, base: &str, pointer: &str) -> String {
        let prefix = format!("{}/", append_token(base, "parameters"));
        let Some(rest) = pointer.strip_prefix(&prefix) else {
            return pointer.to_owned();
        };
        let (old_token, suffix) = match rest.split_once('/') {
            Some((old, suffix)) => (old, Some(suffix)),
            None => (rest, None),
        };
        let Ok(old_index) = old_token.parse::<usize>() else {
            return pointer.to_owned();
        };
        let Some(new_index) = self.new_index(old_index) else {
            return pointer.to_owned();
        };
        let mut remapped = append_token(&append_token(base, "parameters"), &new_index.to_string());
        if let Some(suffix) = suffix {
            remapped.push('/');
            remapped.push_str(suffix);
        }
        remapped
    }

    /// Map a compacted parameter pointer back to the stored draft's original
    /// parameter index before writing evidence updates back to the row.
    fn unmap_pointer(&self, base: &str, pointer: &str) -> String {
        let prefix = format!("{}/", append_token(base, "parameters"));
        let Some(rest) = pointer.strip_prefix(&prefix) else {
            return pointer.to_owned();
        };
        let (new_token, suffix) = match rest.split_once('/') {
            Some((new, suffix)) => (new, Some(suffix)),
            None => (rest, None),
        };
        let Ok(new_index) = new_token.parse::<usize>() else {
            return pointer.to_owned();
        };
        let Some(old_index) = self.old_index(new_index) else {
            return pointer.to_owned();
        };
        let mut unmapped = append_token(&append_token(base, "parameters"), &old_index.to_string());
        if let Some(suffix) = suffix {
            unmapped.push('/');
            unmapped.push_str(suffix);
        }
        unmapped
    }

    fn remap_kept_records(&self, base: &str, kept: &mut [KeptElementRecord]) {
        for record in kept {
            record.pointer = self.remap_pointer(base, &record.pointer);
        }
    }
}

static ASSEMBLE_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn temporary_sibling(out_dir: &Path, filename: &str) -> PathBuf {
    let seq = ASSEMBLE_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    out_dir.join(format!(".{filename}.tmp-{}-{seq}", std::process::id()))
}

fn temporary_backup(out_dir: &Path, filename: &str) -> PathBuf {
    let seq = ASSEMBLE_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    out_dir.join(format!(".{filename}.bak-{}-{seq}", std::process::id()))
}

/// Commit both assembled outputs as an all-or-nothing pair.
///
/// Existing regular-file targets are moved to sibling backup paths before the
/// new files are renamed into place. If either rename fails, the newly placed
/// file (if any) is removed and the backups are restored, so the previous
/// `openapi.yaml`/`evidence.json` pair is preserved. Non-file targets (for
/// example a directory blocking `evidence.json`) are left in place untouched
/// so the rename fails and rolls back. All temporary and backup paths are
/// cleaned up on success and on the rollback paths.
fn commit_assembled_outputs(
    out_dir: &Path,
    openapi_tmp: &Path,
    evidence_tmp: &Path,
    openapi_path: &Path,
    evidence_path: &Path,
    rename: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let openapi_backup = temporary_backup(out_dir, OPENAPI_FILENAME);
    let evidence_backup = temporary_backup(out_dir, EVIDENCE_FILENAME);
    let mut openapi_backed_up = false;
    let mut evidence_backed_up = false;

    // Back up existing regular-file outputs. Leave non-file blockers
    // untouched so the final rename fails instead of moving/deleting them.
    if openapi_path.is_file() {
        if let Err(err) = rename(openapi_path, &openapi_backup) {
            let _ = fs::remove_file(openapi_tmp);
            let _ = fs::remove_file(evidence_tmp);
            return Err(err);
        }
        openapi_backed_up = true;
    }
    if evidence_path.is_file() {
        if let Err(err) = rename(evidence_path, &evidence_backup) {
            if openapi_backed_up {
                let _ = rename(&openapi_backup, openapi_path);
            }
            let _ = fs::remove_file(openapi_tmp);
            let _ = fs::remove_file(evidence_tmp);
            return Err(err);
        }
        evidence_backed_up = true;
    }

    if let Err(err) = rename(openapi_tmp, openapi_path) {
        if openapi_backed_up {
            let _ = rename(&openapi_backup, openapi_path);
        }
        if evidence_backed_up {
            let _ = rename(&evidence_backup, evidence_path);
        }
        let _ = fs::remove_file(openapi_tmp);
        let _ = fs::remove_file(evidence_tmp);
        return Err(err);
    }

    if let Err(err) = rename(evidence_tmp, evidence_path) {
        // Compensate: remove the just-placed openapi output and restore both
        // backups so the old pair is intact.
        let _ = fs::remove_file(openapi_path);
        if openapi_backed_up {
            let _ = rename(&openapi_backup, openapi_path);
        }
        if evidence_backed_up {
            let _ = rename(&evidence_backup, evidence_path);
        }
        let _ = fs::remove_file(openapi_tmp);
        let _ = fs::remove_file(evidence_tmp);
        return Err(err);
    }

    if openapi_backed_up {
        let _ = fs::remove_file(&openapi_backup);
    }
    if evidence_backed_up {
        let _ = fs::remove_file(&evidence_backup);
    }
    Ok(())
}

/// Write both assembled outputs to sibling temp files first, then commit the
/// pair atomically with backup/restore rollback; remove any temporary files
/// if writing or renaming fails.
fn write_assembled_outputs(
    out_dir: &Path,
    openapi_path: &Path,
    evidence_path: &Path,
    yaml: &str,
    evidence_json: &str,
) -> Result<(), AppError> {
    fs::create_dir_all(out_dir)?;
    let openapi_tmp = temporary_sibling(out_dir, OPENAPI_FILENAME);
    let evidence_tmp = temporary_sibling(out_dir, EVIDENCE_FILENAME);
    if let Err(err) = fs::write(&openapi_tmp, yaml.as_bytes()) {
        let _ = fs::remove_file(&openapi_tmp);
        return Err(err.into());
    }
    if let Err(err) = fs::write(&evidence_tmp, evidence_json.as_bytes()) {
        let _ = fs::remove_file(&openapi_tmp);
        let _ = fs::remove_file(&evidence_tmp);
        return Err(err.into());
    }
    let mut rename = |from: &Path, to: &Path| fs::rename(from, to);
    commit_assembled_outputs(
        out_dir,
        &openapi_tmp,
        &evidence_tmp,
        openapi_path,
        evidence_path,
        &mut rename,
    )
    .map_err(AppError::from)
}

/// Prune a stored draft down to the elements that passed the citation gate,
/// so dropped elements can never be emitted. Returns `None` when the
/// fragment's root (schema declaration or route operation) was dropped, or
/// when a route has no surviving responses.
fn prune_fragment_to_kept(
    fragment: &DraftFragment,
    kept: &BTreeSet<String>,
    parameter_remap: &RouteParameterRemap,
) -> Option<DraftFragment> {
    match fragment {
        DraftFragment::Schema(schema) => {
            let base = schema_pointer(&schema.name);
            if !kept.contains(&base) {
                return None;
            }
            let description = keep_description(
                schema.description.as_ref(),
                &append_token(&base, "description"),
                kept,
            );
            let properties =
                prune_property_map(&append_token(&base, "properties"), &schema.properties, kept);
            let mut pruned = schema.clone();
            pruned.description = description;
            pruned.properties = properties;
            Some(DraftFragment::Schema(pruned))
        }
        DraftFragment::Route(route) => {
            let base = route_pointer(route.method.as_str(), &route.path);
            if !kept.contains(&base) {
                return None;
            }
            let summary = keep_description(
                route.summary.as_ref(),
                &append_token(&base, "summary"),
                kept,
            );
            let description = keep_description(
                route.description.as_ref(),
                &append_token(&base, "description"),
                kept,
            );
            let params_base = append_token(&base, "parameters");
            let mut parameters = Vec::new();
            for (old_index, parameter) in route.parameters.iter().enumerate() {
                let Some(new_index) = parameter_remap.new_index(old_index) else {
                    continue;
                };
                let pointer = append_token(&params_base, &new_index.to_string());
                if !kept.contains(&pointer) {
                    continue;
                }
                let mut parameter = parameter.clone();
                parameter.description = keep_description(
                    parameter.description.as_ref(),
                    &append_token(&pointer, "description"),
                    kept,
                );
                parameters.push(parameter);
            }
            let request_body = route.request_body.as_ref().and_then(|body| {
                let pointer = append_token(&base, "requestBody");
                if !kept.contains(&pointer) {
                    return None;
                }
                let mut body = body.clone();
                body.description = keep_description(
                    body.description.as_ref(),
                    &append_token(&pointer, "description"),
                    kept,
                );
                if !body.properties.is_empty() {
                    body.properties = prune_property_map(
                        &append_token(&pointer, "properties"),
                        &body.properties,
                        kept,
                    );
                }
                if body.schema_ref.is_none() && body.properties.is_empty() {
                    return None;
                }
                Some(body)
            });
            let responses_base = append_token(&base, "responses");
            let mut responses = BTreeMap::new();
            for (status, response) in &route.responses {
                let pointer = append_token(&responses_base, status);
                if !kept.contains(&pointer) {
                    continue;
                }
                let mut response = response.clone();
                response.description = keep_description(
                    response.description.as_ref(),
                    &append_token(&pointer, "description"),
                    kept,
                );
                if !response.headers.is_empty() {
                    let headers_base = append_token(&pointer, "headers");
                    let mut headers = BTreeMap::new();
                    for (name, header) in &response.headers {
                        let header_pointer = append_token(&headers_base, name);
                        if let Some(pruned) = prune_property(header_pointer, header, kept) {
                            headers.insert(name.clone(), pruned);
                        }
                    }
                    response.headers = headers;
                }
                if !response.properties.is_empty() {
                    response.properties = prune_property_map(
                        &append_token(&pointer, "properties"),
                        &response.properties,
                        kept,
                    );
                }
                responses.insert(status.clone(), response);
            }
            if responses.is_empty() {
                return None;
            }
            let security = route.security.as_ref().and_then(|security| {
                if kept.contains(&append_token(&base, "security")) {
                    Some(security.clone())
                } else {
                    None
                }
            });
            let mut pruned = (**route).clone();
            pruned.summary = summary;
            pruned.description = description;
            pruned.parameters = parameters;
            pruned.request_body = request_body;
            pruned.responses = responses;
            pruned.security = security;
            Some(DraftFragment::Route(Box::new(pruned)))
        }
    }
}

fn keep_description(
    description: Option<&String>,
    pointer: &str,
    kept: &BTreeSet<String>,
) -> Option<String> {
    description.filter(|_| kept.contains(pointer)).cloned()
}

fn prune_property_map(
    base: &str,
    properties: &BTreeMap<String, PropertyDraft>,
    kept: &BTreeSet<String>,
) -> BTreeMap<String, PropertyDraft> {
    let mut out = BTreeMap::new();
    for (name, property) in properties {
        let pointer = append_token(base, name);
        if let Some(pruned) = prune_property(pointer, property, kept) {
            out.insert(name.clone(), pruned);
        }
    }
    out
}

fn prune_property(
    pointer: String,
    property: &PropertyDraft,
    kept: &BTreeSet<String>,
) -> Option<PropertyDraft> {
    if !kept.contains(&pointer) {
        return None;
    }
    let mut pruned = property.clone();
    pruned.description = keep_description(
        pruned.description.as_ref(),
        &append_token(&pointer, "description"),
        kept,
    );
    if !pruned.properties.is_empty() {
        pruned.properties = prune_property_map(
            &append_token(&pointer, "properties"),
            &pruned.properties,
            kept,
        );
    }
    if let Some(items) = &pruned.items {
        let items_pointer = append_token(&pointer, "items");
        pruned.items = prune_property(items_pointer, items, kept).map(Box::new);
    }
    Some(pruned)
}

/// Outcome of [`exclude_workspace_from_git`], reported by `nasca init`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum GitExcludeStatus {
    /// `.nasca/` was appended to the repository's `info/exclude` file.
    Added {
        /// The `info/exclude` file that was written, as an absolute path: the
        /// git directory is canonicalized (`..` and symlinks above `info/`
        /// resolved), and neither `info/` nor `exclude` is a symbolic link
        /// (a symlinked one is refused, see
        /// [`GitExcludeStatus::Failed`]). It belongs to the enclosing git
        /// repository, so it can be outside the repository root (a root that
        /// is a subdirectory of a work tree, a linked worktree, or a
        /// submodule).
        path: PathBuf,
    },
    /// `.nasca/` is already ignored (by `info/exclude`, `.gitignore`, or a
    /// global excludes file); nothing was written.
    AlreadyIgnored,
    /// The repository root is not inside a git work tree; nothing was
    /// written.
    NotGitRepo,
    /// No `git` executable was found in the absolute directories of `PATH`
    /// (empty and relative entries are never searched), so Nasca could not
    /// tell whether the root is a git work tree; nothing was written.
    GitNotFound,
    /// The exclude file could not be written, or was refused because
    /// `info/` or `info/exclude` is a symbolic link or not a directory /
    /// regular file (nothing is written through a link). `init` still
    /// succeeds; the caller should warn so the state DB is not committed by
    /// accident.
    Failed {
        /// Human-readable reason.
        reason: String,
    },
}

/// Pattern appended to `info/exclude` so the workspace state DB stays out of
/// `git status`. Unanchored, so it also covers a workspace initialized in a
/// subdirectory of the work tree.
const NASCA_GIT_EXCLUDE_PATTERN: &str = ".nasca/";

/// Environment variables that point git at a repository, work tree, or index
/// other than the one under `-C`. Nasca always names the repository root
/// explicitly, so an inherited value (for example when run from another
/// repository's git hook) must not redirect its git calls.
///
/// The discovery controls `GIT_CEILING_DIRECTORIES` and
/// `GIT_DISCOVERY_ACROSS_FILESYSTEM` are deliberately kept. They only decide
/// how far up from the root git searches for an enclosing repository (a
/// ceiling stops the walk; the filesystem flag lets it cross, or stops it at,
/// a mount boundary), so they can never point git at a repository that does
/// not enclose the root. They come from the operator's own environment, and a
/// user who sets them (for example to keep tools out of a home-directory
/// repository) expects Nasca to respect them.
const GIT_LOCATION_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
];

/// A `git -C repo_root` command that cannot execute repository-configured
/// programs.
///
/// Nasca's own git calls (`rev-parse`, `check-ignore --no-index`) do not read
/// the index or run hooks, but a repository's `.git/config` is untrusted
/// input (an agent or an unpacked archive can write it). So every call also
/// disables `core.fsmonitor` (a command git runs when it reads the index) and
/// points `core.hooksPath` at `/dev/null`, and the repository-location
/// variables in [`GIT_LOCATION_ENV`] are removed.
///
/// `git` itself is resolved through the absolute directories of `PATH` only
/// ([`crate::io::program_path::resolve_program_on_path`]): an empty or `.`
/// entry would otherwise run a `git` planted in the current directory, which
/// is usually the repository. If no `git` is found, the spawn fails as if git
/// were not installed (no commit recorded, `git_exclude` is `git_not_found`).
fn git_command(repo_root: &Path) -> Command {
    let git = find_git().unwrap_or_else(|| {
        // Never `Command::new("git")`: that would fall back to `execvp`'s
        // own search. A path that does not exist fails like a missing git.
        crate::io::program_path::resolve_program_on_path(Path::new("git"), None)
    });
    let mut command = Command::new(git);
    command
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .arg("-C")
        .arg(repo_root)
        .stdin(std::process::Stdio::null());
    for key in GIT_LOCATION_ENV {
        command.env_remove(key);
    }
    #[cfg(test)]
    tests::hermetic_git_env(&mut command);
    command
}

/// The `git` that Nasca runs: the first one this process can execute in an
/// absolute `PATH` directory.
fn find_git() -> Option<PathBuf> {
    crate::io::program_path::find_on_path("git", std::env::var_os("PATH").as_deref())
}

/// The exclude file to write for a `--git-path info/exclude` result
/// (relative to `repo_root`, or absolute): the git directory above `info/`
/// is canonicalized, so the result is absolute and free of `..` and of
/// symlinks above `info/`, then `info/exclude` is appended unresolved.
/// The last two components are deliberately not resolved:
/// [`append_exclude_pattern`] refuses them if they are symbolic links.
fn exclude_file_location(repo_root: &Path, git_path: &Path) -> Result<PathBuf, String> {
    let joined = repo_root.join(git_path);
    let parts = joined.file_name().zip(joined.parent().and_then(|info| {
        info.file_name()
            .map(|info_name| (info_name, info.parent().unwrap_or(Path::new(""))))
    }));
    let Some((file_name, (info_name, git_dir))) = parts else {
        return Err(format!(
            "unexpected git rev-parse --git-path info/exclude output: {}",
            git_path.display()
        ));
    };
    let git_dir = if git_dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        git_dir
    };
    let canonical =
        fs::canonicalize(git_dir).map_err(|err| format!("{}: {err}", git_dir.display()))?;
    Ok(canonical.join(info_name).join(file_name))
}

/// Keep `.nasca/` out of `git status` by appending it to the repository's
/// `info/exclude` file, idempotently.
///
/// The exclude file is located with `git rev-parse --git-path info/exclude`,
/// which resolves linked worktrees (where `.git` is a file) and
/// `$GIT_COMMON_DIR` correctly. The file belongs to the repository that
/// encloses `repo_root`, so it can be outside `repo_root`. Which git directory
/// that is comes from the repository's own `.git` (a `.git` file,
/// `.git/commondir`, or a symlinked `.git`), so a crafted repository can name
/// another git directory; only the `.nasca/` line is appended there. The reported path
/// is absolute, with the git directory canonicalized. A symbolic link (or a
/// non-directory / non-regular file) at `info/` or `info/exclude` is refused
/// with [`GitExcludeStatus::Failed`] and nothing is written: a repository's
/// `.git/` is untrusted, and appending through a link would modify a file
/// outside the git directory. If `.nasca/` is already ignored (checked with
/// `git check-ignore --no-index`, which never reads the index) or the pattern
/// is already present, nothing is written. Every git call disables
/// `core.fsmonitor` and hooks, ignores inherited `GIT_DIR`-style variables,
/// and runs the `git` found in an absolute `PATH` directory, so neither
/// repository config nor a `git` planted in the repository can make it run
/// a program.
/// Never fails: problems are reported as [`GitExcludeStatus::Failed`].
#[must_use]
pub fn exclude_workspace_from_git(repo_root: &Path) -> GitExcludeStatus {
    if find_git().is_none() {
        return GitExcludeStatus::GitNotFound;
    }
    let git = |args: &[&str]| git_command(repo_root).args(args).output();
    let inside = git(&["rev-parse", "--is-inside-work-tree"]);
    match inside {
        Ok(output) if output.status.success() && output.stdout.trim_ascii() == b"true" => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return GitExcludeStatus::GitNotFound;
        }
        _ => return GitExcludeStatus::NotGitRepo,
    }
    if git(&[
        "check-ignore",
        "--no-index",
        "-q",
        NASCA_GIT_EXCLUDE_PATTERN,
    ])
    .is_ok_and(|output| output.status.success())
    {
        return GitExcludeStatus::AlreadyIgnored;
    }
    let exclude_path = match git(&["rev-parse", "--git-path", "info/exclude"]) {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            let relative = PathBuf::from(text.trim_end_matches(['\n', '\r']));
            if relative.as_os_str().is_empty() {
                return GitExcludeStatus::Failed {
                    reason: "git rev-parse --git-path info/exclude returned nothing".to_owned(),
                };
            }
            // `--git-path` is relative to the directory git ran in (`-C`),
            // e.g. `../.git/info/exclude` from a subdirectory root.
            match exclude_file_location(repo_root, &relative) {
                Ok(path) => path,
                Err(reason) => return GitExcludeStatus::Failed { reason },
            }
        }
        Ok(output) => {
            return GitExcludeStatus::Failed {
                reason: format!(
                    "git rev-parse --git-path info/exclude failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
            };
        }
        Err(err) => {
            return GitExcludeStatus::Failed {
                reason: format!("could not run git: {err}"),
            };
        }
    };
    match append_exclude_pattern(&exclude_path) {
        Ok(true) => GitExcludeStatus::Added { path: exclude_path },
        Ok(false) => GitExcludeStatus::AlreadyIgnored,
        Err(err) => GitExcludeStatus::Failed {
            reason: format!("{}: {err}", exclude_path.display()),
        },
    }
}

/// Append [`NASCA_GIT_EXCLUDE_PATTERN`] to `path` (an `info/exclude` file)
/// unless a line already names it. Returns whether the file was written.
///
/// Never follows a symbolic link at `info/` or at `path`:
///
/// - `info/` must be a real directory. A missing one is created with
///   `create_dir`, which fails instead of following a link that appears at
///   that name.
/// - `path` must be absent or a regular file.
/// - On Unix the checks are also enforced at open time, closing the window
///   between check and write: `info/` is opened with
///   `O_DIRECTORY | O_NOFOLLOW` and the file with `openat(..., O_NOFOLLOW)`
///   relative to that directory, and the opened file must be a regular file.
///
/// The file is read and appended through the same open handle.
fn append_exclude_pattern(path: &Path) -> std::io::Result<bool> {
    use std::io::{Read, Write};
    let refuse = |message: String| std::io::Error::other(message);
    let (Some(info_dir), Some(file_name)) = (path.parent(), path.file_name()) else {
        return Err(refuse(format!("not a file path: {}", path.display())));
    };
    match fs::symlink_metadata(info_dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(refuse(format!(
                "{} is a symbolic link; not following it",
                info_dir.display()
            )));
        }
        Ok(meta) if !meta.is_dir() => {
            return Err(refuse(format!("{} is not a directory", info_dir.display())));
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => fs::create_dir(info_dir)?,
        Err(err) => return Err(err),
    }
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(refuse("is a symbolic link; not following it".to_owned()));
        }
        Ok(meta) if !meta.is_file() => {
            return Err(refuse("is not a regular file".to_owned()));
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let mut file = open_exclude_file(info_dir, file_name)?;
    if !file.metadata()?.is_file() {
        return Err(refuse("is not a regular file".to_owned()));
    }
    let mut existing = String::new();
    file.read_to_string(&mut existing)?;
    let present = existing.lines().map(str::trim).any(|line| {
        matches!(
            line,
            ".nasca" | ".nasca/" | "/.nasca" | "/.nasca/" | ".nasca/**"
        )
    });
    if present {
        return Ok(false);
    }
    let mut addition = String::new();
    if !existing.is_empty() && !existing.ends_with('\n') {
        addition.push('\n');
    }
    addition.push_str("# Nasca workspace state (added by `nasca init`)\n");
    addition.push_str(NASCA_GIT_EXCLUDE_PATTERN);
    addition.push('\n');
    file.write_all(addition.as_bytes())?;
    Ok(true)
}

/// Open `info_dir/file_name` for reading and appending, creating it if
/// missing, without following a symbolic link at either component: the
/// directory is opened with `O_DIRECTORY | O_NOFOLLOW` and the file is
/// opened relative to it with `openat(O_NOFOLLOW)`. `O_NONBLOCK` keeps a
/// FIFO swapped in after the checks from blocking the open; the caller then
/// rejects it as not a regular file.
#[cfg(unix)]
fn open_exclude_file(info_dir: &Path, file_name: &std::ffi::OsStr) -> std::io::Result<fs::File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(info_dir)?;
    let name = std::ffi::CString::new(file_name.as_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let mode: libc::c_uint = 0o666;
    // SAFETY: `dir` is an open directory descriptor and `name` a valid
    // NUL-terminated string, both alive for the call; `openat` only reads
    // them.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDWR
                | libc::O_APPEND
                | libc::O_CREAT
                | libc::O_NOFOLLOW
                | libc::O_NONBLOCK
                | libc::O_CLOEXEC,
            mode,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `fd` was just returned by `openat`, is valid, and is owned by
    // nothing else.
    Ok(unsafe { fs::File::from_raw_fd(fd) })
}

/// Open `info_dir/file_name` for reading and appending, creating it if
/// missing. Off Unix the symbolic-link refusal relies on the
/// `symlink_metadata` checks in [`append_exclude_pattern`] just before.
#[cfg(not(unix))]
fn open_exclude_file(info_dir: &Path, file_name: &std::ffi::OsStr) -> std::io::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .open(info_dir.join(file_name))
}

fn git_head(repo: &Path) -> String {
    let output = git_command(repo).args(["rev-parse", "HEAD"]).output();
    match output {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            text.trim().to_owned()
        }
        _ => String::new(),
    }
}

fn parse_include_patterns(includes: &[String]) -> Result<Vec<GlobPattern>, AppError> {
    includes
        .iter()
        .map(|raw| {
            validate_glob_pattern(raw)?;
            Ok(GlobPattern::new(raw.clone()))
        })
        .collect()
}

fn validate_glob_pattern(pattern: &str) -> Result<(), AppError> {
    let invalid = |reason: &str| AppError::InvalidGlobPattern {
        pattern: pattern.to_owned(),
        reason: reason.to_owned(),
    };
    if pattern.trim().is_empty() {
        return Err(invalid("pattern is empty"));
    }
    if pattern.chars().any(char::is_control) {
        return Err(invalid("pattern contains a control character"));
    }
    if brace_alternatives_exceed(pattern, MAX_BRACE_EXPANSIONS) {
        return Err(invalid(&format!(
            "brace expansion exceeds {MAX_BRACE_EXPANSIONS} alternatives"
        )));
    }
    Ok(())
}

fn brace_alternatives_exceed(pattern: &str, limit: usize) -> bool {
    let chars: Vec<char> = pattern.chars().collect();
    let mut budget = limit.saturating_add(1);
    let mut count = 0usize;
    expand_brace_count(&chars, &mut budget, &mut count);
    count > limit
}

fn expand_brace_count(pattern: &[char], budget: &mut usize, count: &mut usize) {
    if *budget == 0 {
        return;
    }
    let Some((open, close)) = find_brace_group(pattern) else {
        *budget -= 1;
        *count += 1;
        return;
    };
    let prefix = &pattern[..open];
    let content = &pattern[open + 1..close];
    let suffix = &pattern[close + 1..];
    for part in split_top_level_commas(content) {
        if *budget == 0 {
            return;
        }
        let mut combined = Vec::with_capacity(prefix.len() + part.len() + suffix.len());
        combined.extend_from_slice(prefix);
        combined.extend_from_slice(part);
        combined.extend_from_slice(suffix);
        expand_brace_count(&combined, budget, count);
    }
}

fn find_brace_group(pattern: &[char]) -> Option<(usize, usize)> {
    let mut start = 0;
    while start < pattern.len() {
        if pattern[start] == '\\' {
            start += 2;
            continue;
        }
        if pattern[start] != '{' {
            start += 1;
            continue;
        }
        let mut depth = 0usize;
        let mut index = start;
        while index < pattern.len() {
            match pattern[index] {
                '\\' => {
                    index += 2;
                    continue;
                }
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((start, index));
                    }
                }
                _ => {}
            }
            index += 1;
        }
        start += 1;
    }
    None
}

fn split_top_level_commas(content: &[char]) -> Vec<&[char]> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut part_start = 0;
    let mut index = 0;
    while index < content.len() {
        match content[index] {
            '\\' => {
                index += 2;
                continue;
            }
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&content[part_start..index]);
                part_start = index + 1;
            }
            _ => {}
        }
        index += 1;
    }
    parts.push(&content[part_start.min(content.len())..]);
    parts
}

fn schema_inputs_from_discovery(discovery: &RegistryDiscovery) -> Vec<SchemaTaskInput> {
    discovery
        .schemas
        .iter()
        .map(schema_input_from_adapter)
        .collect()
}

fn schema_input_from_adapter(schema: &AdapterSchema) -> SchemaTaskInput {
    SchemaTaskInput {
        name: schema.name.clone(),
        source_kind: schema.source_kind,
        discovery_source: schema.discovery_source,
        declaration_span: schema.declaration_span.clone(),
        property_spans: schema.property_spans.clone(),
        property_metadata: schema.property_metadata.clone(),
    }
}

fn route_inputs_from_discovery(discovery: &RegistryDiscovery) -> Vec<RouteTaskInput> {
    discovery
        .routes
        .iter()
        .map(|route| {
            let claim = &route.claim;
            RouteTaskInput {
                method: claim.method,
                path: claim.path.clone(),
                transport: claim.transport,
                discovery_source: claim.discovery_source,
                operation_citation: claim.operation_citation.clone(),
                handler_citation: Some(claim.handler_citation.clone()),
                nearby_schema_spans: claim.nearby_schema_spans.clone(),
                security: claim.security,
                view_name: claim.view_name.clone(),
            }
        })
        .collect()
}

fn build_exclusion_task(
    exclusion: &crate::adapters::AdapterExclusion,
) -> Result<Task, PayloadError> {
    let target_key = format!("{} {}", exclusion.method.as_str(), exclusion.path);
    let task_id = format!("exclude:{target_key}");
    let payload = TaskPayload::Requeue(RequeuePayload::new(
        task_id.clone(),
        target_key.clone(),
        exclusion.reason.clone(),
    ));
    let mut task = Task::pending(task_id, TaskKind::Requeue, target_key);
    task.discovery_source = Some(DiscoverySource::AdapterStatic.as_str().to_owned());
    task.status = TaskStatus::Excluded;
    task.payload_json = Some(payload.to_json()?);
    Ok(task)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process::Command;
    use std::sync::{Arc, Barrier};
    use std::thread;

    use tempfile::tempdir;

    use super::*;
    use crate::core::fragment::{
        ParameterDraft, ParameterLocation, PropertyDraft, RequestBodyDraft, ResponseDraft,
        RouteFragment, SchemaFragment, SchemaType, SecurityDraft,
    };
    use crate::io::openapi_emit::EmitError;
    use crate::io::store::TaskStatus;

    const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.8"
serde = { version = "1", features = ["derive"] }
"#;

    const AXUM_SOURCE: &str = r#"use axum::{Router, routing::get};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(get_runs))
        .route_service("/operator", ServeFile::new("operator.html"))
}

async fn get_runs() -> axum::Json<RunSummary> {
    todo!()
}
"#;

    const AXUM_MULTI_SOURCE: &str = r#"use axum::{Router, routing::get};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/a", get(get_a))
        .route("/api/b", get(get_b))
}

async fn get_a() -> axum::Json<RunSummary> {
    todo!()
}

async fn get_b() -> axum::Json<RunSummary> {
    todo!()
}
"#;

    const PYTHON_HA_SOURCE: &str = r#"from typing import TypedDict

from homeassistant.components.http import HomeAssistantView


class RunSummary(TypedDict):
    id: str


class ApiStatusView(HomeAssistantView):
    url = "/api/status"
    name = "api:status"
    requires_auth = False

    async def get(self, request):
        return self.json({"message": "ok"})
"#;

    fn write_repo(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempdir().expect("tempdir");
        for (rel, content) in files {
            let path = dir.path().join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create parent");
            }
            fs::write(&path, content).expect("write fixture");
        }
        let root = dir.path().to_path_buf();
        (dir, root)
    }

    fn axum_repo() -> (tempfile::TempDir, PathBuf) {
        write_repo(&[("Cargo.toml", AXUM_CARGO), ("src/server.rs", AXUM_SOURCE)])
    }

    fn python_ha_repo() -> (tempfile::TempDir, PathBuf) {
        write_repo(&[("homeassistant/components/api/views.py", PYTHON_HA_SOURCE)])
    }

    fn span(file: &str, line: u32, snippet: &str) -> SourceSpan {
        SourceSpan {
            file: file.to_owned(),
            start_line: line,
            end_line: line,
            snippet: snippet.to_owned(),
        }
    }

    fn schema_input(name: &str, line: u32) -> SchemaTaskInput {
        SchemaTaskInput::new(
            name,
            SourceKind::DeterministicStatic,
            span("sim/src/domain.rs", line, "pub struct RunSummary {"),
        )
        .with_property_span(
            "id",
            span("sim/src/domain.rs", line + 1, "    pub id: String,"),
        )
    }

    fn route_input(method: Method, path: &str) -> RouteTaskInput {
        RouteTaskInput::new(
            method,
            path,
            Transport::Http,
            DiscoverySource::AdapterStatic,
            span(
                "sim/src/server.rs",
                334,
                ".route(\"/api/runs\", get(get_runs).post(post_run))",
            ),
            Some(span(
                "sim/src/server.rs",
                480,
                "async fn post_run(Json(req): Json<CreateRunRequest>) -> Json<RunSummary>",
            )),
        )
        .with_nearby_schema_span(
            "CreateRunRequest",
            span(
                "sim/src/domain.rs",
                90,
                "pub struct CreateRunRequest { pub seed: u64 }",
            ),
        )
    }

    fn schema_index() -> Vec<SchemaIndexEntry> {
        vec![
            SchemaIndexEntry::new("CreateRunRequest")
                .with_task_id("schema:CreateRunRequest")
                .with_citation(span(
                    "sim/src/domain.rs",
                    90,
                    "pub struct CreateRunRequest { pub seed: u64 }",
                ))
                .with_source_kind(SourceKind::DeterministicStatic),
            SchemaIndexEntry::new("RunSummary")
                .with_task_id("schema:RunSummary")
                .with_citation(span("sim/src/domain.rs", 120, "pub struct RunSummary {"))
                .with_source_kind(SourceKind::DeterministicStatic),
        ]
    }

    #[test]
    fn app_tracks_repo_root() {
        let app = App::new("/tmp/repo");
        assert_eq!(app.repo_root(), Some(Path::new("/tmp/repo")));
    }

    #[test]
    fn build_schema_task_embeds_spans_and_schema_index() {
        let input = schema_input("RunSummary", 120);
        let index = schema_index();
        let task = build_schema_task(&input, &index).expect("build schema task");

        assert_eq!(task.id, "schema:RunSummary");
        assert_eq!(task.kind, TaskKind::Schema);
        assert_eq!(task.target_key, "RunSummary");
        assert_eq!(task.transport, None);
        assert_eq!(task.discovery_source.as_deref(), Some("adapter_static"));

        let payload = TaskPayload::from_json(task.payload_json.as_deref().expect("payload_json"))
            .expect("parse payload");
        assert_eq!(payload.kind(), TaskKind::Schema);
        assert_eq!(payload.task_id(), "schema:RunSummary");
        assert_eq!(payload.schema_index(), index.as_slice());
        let TaskPayload::Schema(schema) = payload else {
            panic!("expected schema payload");
        };
        assert_eq!(schema.schema_name, "RunSummary");
        assert_eq!(schema.source_kind, SourceKind::DeterministicStatic);
        assert_eq!(
            schema.source_spans.declaration_span,
            Some(span("sim/src/domain.rs", 120, "pub struct RunSummary {"))
        );
        assert_eq!(
            schema.source_spans.property_spans["id"],
            span("sim/src/domain.rs", 121, "    pub id: String,")
        );
    }

    #[test]
    fn build_schema_task_and_claim_payload_carry_property_metadata() {
        let input = schema_input("RunSummary", 120).with_property_metadata(
            "runId",
            AdapterProperty::new("run_id", "runId", SchemaType::String, true),
        );
        let task = build_schema_task(&input, &[]).expect("build schema task");
        let payload = TaskPayload::from_json(task.payload_json.as_deref().expect("payload_json"))
            .expect("parse payload");
        let TaskPayload::Schema(schema) = payload else {
            panic!("expected schema payload");
        };
        let metadata = &schema.source_spans.property_metadata["runId"];
        assert_eq!(metadata.rust_name, "run_id");
        assert_eq!(metadata.wire_name, "runId");
        assert_eq!(metadata.schema_type, SchemaType::String);
        assert!(metadata.required);

        let claim = ClaimPayload::from_task(&task, "claim-meta").expect("schema claim payload");
        assert_eq!(
            claim.source_spans.property_metadata["runId"],
            AdapterProperty::new("run_id", "runId", SchemaType::String, true)
        );
        let json = claim.to_json().expect("claim json");
        let value: serde_json::Value = serde_json::from_str(&json).expect("claim json value");
        assert_eq!(
            value["source_spans"]["property_metadata"]["runId"]["rust_name"],
            "run_id"
        );
        assert_eq!(
            value["source_spans"]["property_metadata"]["runId"]["wire_name"],
            "runId"
        );
    }

    #[test]
    fn build_schema_task_rejects_empty_property_metadata_names() {
        let missing_rust = schema_input("RunSummary", 120).with_property_metadata(
            "runId",
            AdapterProperty::new(" ", "runId", SchemaType::String, true),
        );
        let err = build_schema_task(&missing_rust, &[]).expect_err("empty rust_name rejected");
        assert!(matches!(
            err,
            PayloadError::Fragment(FragmentError::MissingField { ref field })
                if field.contains("property_metadata.runId.rust_name")
        ));

        let missing_wire = schema_input("RunSummary", 120).with_property_metadata(
            "runId",
            AdapterProperty::new("run_id", "", SchemaType::String, true),
        );
        let err = build_schema_task(&missing_wire, &[]).expect_err("empty wire_name rejected");
        assert!(matches!(
            err,
            PayloadError::Fragment(FragmentError::MissingField { ref field })
                if field.contains("property_metadata.runId.wire_name")
        ));
    }

    #[test]
    fn build_route_task_embeds_route_handler_and_nearby_spans() {
        let input = route_input(Method::Post, "/api/runs");
        let index = schema_index();
        let task = build_route_task(&input, &index).expect("build route task");

        assert_eq!(task.id, "route:POST /api/runs");
        assert_eq!(task.kind, TaskKind::Route);
        assert_eq!(task.target_key, "POST /api/runs");
        assert_eq!(task.transport.as_deref(), Some("http"));
        assert_eq!(task.discovery_source.as_deref(), Some("adapter_static"));

        let payload = TaskPayload::from_json(task.payload_json.as_deref().expect("payload_json"))
            .expect("parse payload");
        assert_eq!(payload.kind(), TaskKind::Route);
        assert_eq!(payload.schema_index(), index.as_slice());
        let TaskPayload::Route(route) = payload else {
            panic!("expected route payload");
        };
        assert_eq!(route.method, Method::Post);
        assert_eq!(route.path, "/api/runs");
        assert_eq!(route.transport, Transport::Http);
        assert_eq!(
            route.source_spans.route_span,
            Some(span(
                "sim/src/server.rs",
                334,
                ".route(\"/api/runs\", get(get_runs).post(post_run))"
            ))
        );
        assert_eq!(
            route.source_spans.handler_span,
            Some(span(
                "sim/src/server.rs",
                480,
                "async fn post_run(Json(req): Json<CreateRunRequest>) -> Json<RunSummary>"
            ))
        );
        assert_eq!(
            route.source_spans.nearby_schema_spans["CreateRunRequest"],
            span(
                "sim/src/domain.rs",
                90,
                "pub struct CreateRunRequest { pub seed: u64 }"
            )
        );
    }

    #[test]
    fn task_payload_roundtrips_both_variants() {
        let index = schema_index();
        let schema_payload = TaskPayload::Schema(SchemaTaskPayload {
            task_id: "schema:RunSummary".to_owned(),
            schema_name: "RunSummary".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            discovery_source: DiscoverySource::AdapterStatic,
            source_spans: TaskSourceSpans::for_schema(
                span("sim/src/domain.rs", 120, "pub struct RunSummary {"),
                BTreeMap::from([(
                    "id".to_owned(),
                    span("sim/src/domain.rs", 121, "    pub id: String,"),
                )]),
            ),
            schema_index: index.clone(),
        });
        let route_payload = TaskPayload::Route(RouteTaskPayload {
            task_id: "route:POST /api/runs".to_owned(),
            method: Method::Post,
            path: "/api/runs".to_owned(),
            transport: Transport::Http,
            discovery_source: DiscoverySource::AdapterStatic,
            source_spans: TaskSourceSpans::for_route(
                span(
                    "sim/src/server.rs",
                    334,
                    ".route(\"/api/runs\", post(post_run))",
                ),
                Some(span("sim/src/server.rs", 480, "async fn post_run()")),
                BTreeMap::from([(
                    "CreateRunRequest".to_owned(),
                    span("sim/src/domain.rs", 90, "pub struct CreateRunRequest {}"),
                )]),
            ),
            schema_index: index,
            security: None,
            view_name: None,
        });
        for payload in [schema_payload, route_payload] {
            let json = payload.to_json().expect("serialize");
            let parsed = TaskPayload::from_json(&json).expect("deserialize");
            assert_eq!(parsed, payload);
        }
    }

    #[test]
    fn legacy_schema_payload_without_property_metadata_still_parses() {
        let legacy = serde_json::json!({
            "kind": "schema",
            "task_id": "schema:RunSummary",
            "schema_name": "RunSummary",
            "source_kind": "llm_draft",
            "discovery_source": "adapter_static",
            "source_spans": {
                "declaration_span": {
                    "file": "sim/src/domain.rs",
                    "start_line": 120,
                    "end_line": 120,
                    "snippet": "pub struct RunSummary {"
                },
                "property_spans": {
                    "id": {
                        "file": "sim/src/domain.rs",
                        "start_line": 121,
                        "end_line": 121,
                        "snippet": "    pub id: String,"
                    }
                }
            },
            "schema_index": []
        });
        let payload = TaskPayload::from_json(&legacy.to_string())
            .expect("legacy schema payload without property_metadata parses");
        let TaskPayload::Schema(schema) = payload else {
            panic!("expected schema payload");
        };
        assert!(schema.source_spans.property_metadata.is_empty());
        assert_eq!(
            schema.source_spans.property_spans["id"],
            span("sim/src/domain.rs", 121, "    pub id: String,")
        );
    }

    #[test]
    fn enqueue_writes_schema_tasks_before_route_tasks() {
        let mut store = Store::open(":memory:").expect("open store");
        let schemas = vec![
            schema_input("RunSummary", 120),
            schema_input("CreateRunRequest", 90),
        ];
        let routes = vec![
            route_input(Method::Post, "/api/runs"),
            route_input(Method::Get, "/health"),
        ];
        let index = schema_index();
        let tasks = enqueue_discovery_tasks(&mut store, &schemas, &routes, &index)
            .expect("enqueue discovery tasks");
        assert_eq!(
            tasks.iter().map(|task| task.kind).collect::<Vec<_>>(),
            vec![
                TaskKind::Schema,
                TaskKind::Schema,
                TaskKind::Route,
                TaskKind::Route
            ]
        );

        let listed = store
            .list_tasks(None, Some(TaskStatus::Pending))
            .expect("list tasks");
        assert_eq!(
            listed
                .iter()
                .map(|task| task.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "schema:RunSummary",
                "schema:CreateRunRequest",
                "route:POST /api/runs",
                "route:GET /health"
            ]
        );

        // Unfiltered claims follow insertion order, so schemas come first.
        let batch = store
            .claim_batch_at(None, 4, 300, 1_000)
            .expect("claim all");
        assert_eq!(
            batch.tasks.iter().map(|task| task.kind).collect::<Vec<_>>(),
            vec![
                TaskKind::Schema,
                TaskKind::Schema,
                TaskKind::Route,
                TaskKind::Route
            ]
        );
    }

    #[test]
    fn kind_filtered_claims_can_prioritise_schema_then_route() {
        let mut store = Store::open(":memory:").expect("open store");
        let index = schema_index();
        enqueue_discovery_tasks(
            &mut store,
            &[schema_input("RunSummary", 120)],
            &[route_input(Method::Post, "/api/runs")],
            &index,
        )
        .expect("enqueue");

        let schema_batch = store
            .claim_batch_at(Some(TaskKind::Schema), 10, 300, 1_000)
            .expect("claim schemas");
        assert_eq!(schema_batch.tasks.len(), 1);
        assert_eq!(schema_batch.tasks[0].kind, TaskKind::Schema);
        let route_batch = store
            .claim_batch_at(Some(TaskKind::Route), 10, 300, 1_001)
            .expect("claim routes");
        assert_eq!(route_batch.tasks.len(), 1);
        assert_eq!(route_batch.tasks[0].kind, TaskKind::Route);
    }

    #[test]
    fn claim_payload_carries_handler_source_and_nearby_structs() {
        let mut store = Store::open(":memory:").expect("open store");
        let index = schema_index();
        enqueue_discovery_tasks(
            &mut store,
            &[schema_input("RunSummary", 120)],
            &[route_input(Method::Post, "/api/runs")],
            &index,
        )
        .expect("enqueue");
        let batch = store
            .claim_batch_at(Some(TaskKind::Route), 1, 300, 1_000)
            .expect("claim route");
        let task = &batch.tasks[0];
        let claim = build_claim_payload(task, &batch.claim_id).expect("claim payload");

        assert_eq!(claim.task_id, "route:POST /api/runs");
        assert_eq!(claim.kind, TaskKind::Route);
        assert_eq!(claim.target_key, "POST /api/runs");
        assert_eq!(claim.transport, Some(Transport::Http));
        assert_eq!(claim.discovery_source, Some(DiscoverySource::AdapterStatic));
        assert_eq!(claim.claim_id, batch.claim_id);
        assert_eq!(claim.schema_index, index);
        assert_eq!(claim.source_kind, None, "route tasks carry no source kind");
        assert_eq!(
            claim.source_spans.handler_span,
            Some(span(
                "sim/src/server.rs",
                480,
                "async fn post_run(Json(req): Json<CreateRunRequest>) -> Json<RunSummary>"
            ))
        );
        assert_eq!(
            claim.source_spans.nearby_schema_spans["CreateRunRequest"],
            span(
                "sim/src/domain.rs",
                90,
                "pub struct CreateRunRequest { pub seed: u64 }"
            )
        );

        let json = claim.to_json().expect("claim json");
        assert!(json.contains("async fn post_run"));
        assert!(json.contains("pub struct CreateRunRequest"));
        assert!(json.contains("CreateRunRequest"));
        assert!(json.contains("RunSummary"));
    }

    #[test]
    fn claim_payload_for_schema_task_carries_declaration_and_fields() {
        let mut store = Store::open(":memory:").expect("open store");
        let index = schema_index();
        enqueue_discovery_tasks(&mut store, &[schema_input("RunSummary", 120)], &[], &index)
            .expect("enqueue");
        let batch = store
            .claim_batch_at(Some(TaskKind::Schema), 1, 300, 1_000)
            .expect("claim schema");
        let claim = ClaimPayload::from_task(&batch.tasks[0], &batch.claim_id)
            .expect("schema claim payload");

        assert_eq!(claim.kind, TaskKind::Schema);
        assert_eq!(claim.transport, None);
        assert_eq!(claim.discovery_source, Some(DiscoverySource::AdapterStatic));
        assert_eq!(claim.source_kind, Some(SourceKind::DeterministicStatic));
        assert_eq!(
            claim.source_spans.declaration_span,
            Some(span("sim/src/domain.rs", 120, "pub struct RunSummary {"))
        );
        assert_eq!(
            claim.source_spans.property_spans["id"],
            span("sim/src/domain.rs", 121, "    pub id: String,")
        );
        assert_eq!(claim.schema_index, index);
    }

    #[test]
    fn claim_payload_can_override_schema_index_at_claim_time() {
        let index = schema_index();
        let input = schema_input("RunSummary", 120);
        let task = build_schema_task(&input, &index).expect("build");
        let fresh = vec![SchemaIndexEntry::new("FreshSchema")];
        let claim = build_claim_payload_with_schema_index(&task, "claim-9", Some(&fresh))
            .expect("claim payload");
        assert_eq!(claim.schema_index, fresh);
        assert_eq!(claim.claim_id, "claim-9");
    }

    #[test]
    fn requeue_payload_roundtrips_documented_shape() {
        let full = TaskPayload::Requeue(RequeuePayload {
            http_status: Some(418),
            response_json: Some("{\"error\":\"teapot\"}".to_owned()),
            ..RequeuePayload::new(
                "requeue:POST /api/runs",
                "POST /api/runs",
                "unexpectedStatus",
            )
        });
        let json = full.to_json().expect("serialize");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&json).expect("json value"),
            serde_json::json!({
                "kind": "requeue",
                "task_id": "requeue:POST /api/runs",
                "target_key": "POST /api/runs",
                "reason": "unexpectedStatus",
                "http_status": 418,
                "response_json": "{\"error\":\"teapot\"}",
            })
        );
        assert_eq!(TaskPayload::from_json(&json).expect("deserialize"), full);
        assert_eq!(full.kind(), TaskKind::Requeue);
        assert_eq!(full.task_id(), "requeue:POST /api/runs");

        // Minimal payload: optional evidence fields are omitted, not null.
        let minimal = TaskPayload::Requeue(RequeuePayload::new(
            "requeue:GET /health",
            "GET /health",
            "missing-operation-description",
        ));
        let json = minimal.to_json().expect("serialize");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&json).expect("value"),
            serde_json::json!({
                "kind": "requeue",
                "task_id": "requeue:GET /health",
                "target_key": "GET /health",
                "reason": "missing-operation-description",
            })
        );
        assert_eq!(TaskPayload::from_json(&json).expect("parse"), minimal);
    }

    #[test]
    fn requeue_payload_roundtrips_probe_fields_and_accepts_legacy_json() {
        let full = TaskPayload::Requeue(RequeuePayload {
            http_status: Some(200),
            response_json: Some("{\"id\":\"run\"}".to_owned()),
            pointer: Some("/components/schemas/RunSummary/properties/id".to_owned()),
            element_kind: Some("responseField".to_owned()),
            expected: Some("int".to_owned()),
            observed: Some("string".to_owned()),
            canonical_task_id: Some("schema:RunSummary".to_owned()),
            canonical_kind: Some("schema".to_owned()),
            source_kind: Some(SourceKind::LlmDraft),
            ..RequeuePayload::new("requeue:RunSummary", "RunSummary", "typeMismatch")
        });
        let json = full.to_json().expect("serialize");
        let value: serde_json::Value = serde_json::from_str(&json).expect("json value");
        assert_eq!(
            value["pointer"],
            "/components/schemas/RunSummary/properties/id"
        );
        assert_eq!(value["element_kind"], "responseField");
        assert_eq!(value["expected"], "int");
        assert_eq!(value["observed"], "string");
        assert_eq!(value["canonical_task_id"], "schema:RunSummary");
        assert_eq!(value["canonical_kind"], "schema");
        assert_eq!(value["source_kind"], "llm_draft");
        assert_eq!(TaskPayload::from_json(&json).expect("deserialize"), full);

        // A legacy row carrying only the pre-T5.4 fields still deserializes,
        // with every new optional field defaulting to None.
        let legacy = serde_json::json!({
            "kind": "requeue",
            "task_id": "requeue:GET /health",
            "target_key": "GET /health",
            "reason": "missing-operation-description",
            "http_status": 200,
            "response_json": "{}",
        });
        let parsed =
            TaskPayload::from_json(&legacy.to_string()).expect("legacy requeue payload parses");
        let TaskPayload::Requeue(payload) = parsed else {
            panic!("expected requeue payload");
        };
        assert_eq!(payload.pointer, None);
        assert_eq!(payload.element_kind, None);
        assert_eq!(payload.expected, None);
        assert_eq!(payload.observed, None);
        assert_eq!(payload.canonical_task_id, None);
        assert_eq!(payload.canonical_kind, None);
        assert_eq!(payload.source_kind, None);
    }

    #[test]
    fn requeue_payload_maps_probe_requeue_fields() {
        use crate::io::probe_runner::ProbeRequeue;

        let probe = ProbeRequeue {
            task_id: "schema:RunSummary".to_owned(),
            target_key: "RunSummary".to_owned(),
            pointer: Some("/components/schemas/RunSummary/properties/id".to_owned()),
            element_kind: Some("responseField".to_owned()),
            verdict: "typeMismatch".to_owned(),
            expected: Some("int".to_owned()),
            observed: Some("string".to_owned()),
            http_status: Some(200),
            response_json: Some(serde_json::json!({ "id": "run", "token": "secret" })),
        };
        let payload = RequeuePayload::from_probe_requeue(&probe)
            .with_source_kind(SourceKind::DeterministicStatic);
        assert_eq!(payload.task_id, "requeue:RunSummary");
        assert_eq!(payload.target_key, "RunSummary");
        assert_eq!(payload.reason, "typeMismatch");
        assert_eq!(payload.http_status, Some(200));
        let response = payload.response_json.as_deref().expect("response json");
        assert!(response.contains("\"id\":\"run\""), "{response}");
        assert_eq!(
            payload.pointer.as_deref(),
            Some("/components/schemas/RunSummary/properties/id")
        );
        assert_eq!(payload.element_kind.as_deref(), Some("responseField"));
        assert_eq!(payload.expected.as_deref(), Some("int"));
        assert_eq!(payload.observed.as_deref(), Some("string"));
        assert_eq!(
            payload.canonical_task_id.as_deref(),
            Some("schema:RunSummary")
        );
        assert_eq!(payload.canonical_kind.as_deref(), Some("schema"));
        assert_eq!(payload.source_kind, Some(SourceKind::DeterministicStatic));

        // A route-target probe requeue derives canonical_kind route and leaves
        // source_kind unset by default.
        let route_probe = ProbeRequeue {
            task_id: "route:GET /api/runs/{id}".to_owned(),
            target_key: "GET /api/runs/{id}".to_owned(),
            verdict: "unexpectedStatus".to_owned(),
            ..probe
        };
        let route_payload = RequeuePayload::from_probe_requeue(&route_probe);
        assert_eq!(route_payload.task_id, "requeue:GET /api/runs/{id}");
        assert_eq!(
            route_payload.canonical_task_id.as_deref(),
            Some("route:GET /api/runs/{id}")
        );
        assert_eq!(route_payload.canonical_kind.as_deref(), Some("route"));
        assert_eq!(route_payload.source_kind, None);
    }

    #[test]
    fn claim_payload_passes_through_requeue_payload_json() {
        let mut store = Store::open(":memory:").expect("open store");
        let index = schema_index();
        let mut with_payload = Task::pending(
            "requeue:POST /api/runs",
            TaskKind::Requeue,
            "POST /api/runs",
        );
        with_payload.discovery_source = Some("agent_registered".to_owned());
        let requeue = RequeuePayload {
            canonical_task_id: Some("route:POST /api/runs".to_owned()),
            canonical_kind: Some("route".to_owned()),
            source_kind: Some(SourceKind::LlmDraft),
            source_spans: TaskSourceSpans::for_route(
                span(
                    "sim/src/server.rs",
                    334,
                    ".route(\"/api/runs\", post(post_run))",
                ),
                Some(span("sim/src/server.rs", 480, "async fn post_run()")),
                BTreeMap::new(),
            ),
            schema_index: index.clone(),
            ..RequeuePayload::new(
                "requeue:POST /api/runs",
                "POST /api/runs",
                "unexpectedStatus",
            )
        };
        with_payload.payload_json = Some(TaskPayload::Requeue(requeue).to_json().expect("json"));
        store.enqueue_task(&with_payload).expect("enqueue");
        store
            .enqueue_task(&Task::pending(
                "requeue:GET /health",
                TaskKind::Requeue,
                "GET /health",
            ))
            .expect("enqueue bare");

        let batch = store
            .claim_batch_at(Some(TaskKind::Requeue), 2, 300, 1_000)
            .expect("claim requeues");
        assert_eq!(batch.tasks.len(), 2);

        // With a payload: spans, schema index, and transport-free metadata
        // pass through.
        let claim = build_claim_payload(&batch.tasks[0], &batch.claim_id).expect("claim payload");
        assert_eq!(claim.kind, TaskKind::Requeue);
        assert_eq!(claim.target_key, "POST /api/runs");
        assert_eq!(claim.transport, None);
        // The requeue arm surfaces canonical ids and the canonical schema
        // source_kind (when present in the payload).
        assert_eq!(claim.source_kind, Some(SourceKind::LlmDraft));
        assert_eq!(
            claim.canonical_task_id.as_deref(),
            Some("route:POST /api/runs")
        );
        assert_eq!(claim.canonical_kind.as_deref(), Some("route"));
        assert_eq!(
            claim.discovery_source,
            Some(DiscoverySource::AgentRegistered)
        );
        assert_eq!(
            claim.source_spans.route_span,
            Some(span(
                "sim/src/server.rs",
                334,
                ".route(\"/api/runs\", post(post_run))"
            ))
        );
        assert_eq!(claim.schema_index, index);
        assert_eq!(
            claim.requeue,
            Some(RequeuePayload {
                canonical_task_id: Some("route:POST /api/runs".to_owned()),
                canonical_kind: Some("route".to_owned()),
                source_kind: Some(SourceKind::LlmDraft),
                source_spans: TaskSourceSpans::for_route(
                    span(
                        "sim/src/server.rs",
                        334,
                        ".route(\"/api/runs\", post(post_run))",
                    ),
                    Some(span("sim/src/server.rs", 480, "async fn post_run()")),
                    BTreeMap::new(),
                ),
                schema_index: index,
                ..RequeuePayload::new(
                    "requeue:POST /api/runs",
                    "POST /api/runs",
                    "unexpectedStatus",
                )
            })
        );

        // Without a payload (legacy requeue rows): empty spans and index.
        let bare = build_claim_payload(&batch.tasks[1], &batch.claim_id).expect("bare claim");
        assert_eq!(bare.kind, TaskKind::Requeue);
        assert_eq!(bare.source_spans, TaskSourceSpans::default());
        assert!(bare.schema_index.is_empty());
        assert_eq!(bare.requeue, None);
        assert_eq!(bare.canonical_task_id, None);
        assert_eq!(bare.canonical_kind, None);
    }

    #[test]
    fn claim_payload_rejects_requeue_target_key_mismatch() {
        let mut task = Task::pending("requeue:POST /api/runs", TaskKind::Requeue, "POST /other");
        task.payload_json = Some(
            TaskPayload::Requeue(RequeuePayload::new(
                "requeue:POST /api/runs",
                "POST /api/runs",
                "unexpectedStatus",
            ))
            .to_json()
            .expect("json"),
        );
        assert!(matches!(
            build_claim_payload(&task, "claim-1"),
            Err(PayloadError::InvalidPayload { ref reason, .. }) if reason.contains("target_key")
        ));
    }

    #[test]
    fn claim_payload_rejects_route_transport_mismatch() {
        let input = route_input(Method::Post, "/api/runs");
        let mut task = build_route_task(&input, &[]).expect("build route");
        task.transport = Some("sse".to_owned());
        assert!(matches!(
            build_claim_payload(&task, "claim-1"),
            Err(PayloadError::InvalidPayload { ref reason, .. }) if reason.contains("transport")
        ));
    }

    #[test]
    fn claim_payload_rejects_missing_invalid_or_mismatched_payloads() {
        let mut task = Task::pending("route:GET /health", TaskKind::Route, "GET /health");
        assert!(matches!(
            build_claim_payload(&task, "claim-1"),
            Err(PayloadError::MissingPayload { .. })
        ));

        task.payload_json = Some("{not json".to_owned());
        assert!(matches!(
            build_claim_payload(&task, "claim-1"),
            Err(PayloadError::Json(_))
        ));

        let schema_task =
            build_schema_task(&schema_input("RunSummary", 120), &[]).expect("build schema task");
        let mut mismatched = task.clone();
        mismatched.payload_json = schema_task.payload_json.clone();
        assert!(matches!(
            build_claim_payload(&mismatched, "claim-1"),
            Err(PayloadError::PayloadKindMismatch { .. })
        ));

        let mut id_mismatch = schema_task.clone();
        id_mismatch.id = "schema:Other".to_owned();
        assert!(matches!(
            build_claim_payload(&id_mismatch, "claim-1"),
            Err(PayloadError::InvalidPayload { .. })
        ));

        let mut bad_transport = schema_task.clone();
        bad_transport.transport = Some("grpc".to_owned());
        assert!(matches!(
            build_claim_payload(&bad_transport, "claim-1"),
            Err(PayloadError::InvalidTransport { .. })
        ));

        let mut bad_discovery = schema_task;
        bad_discovery.discovery_source = Some("fallback".to_owned());
        assert!(matches!(
            build_claim_payload(&bad_discovery, "claim-1"),
            Err(PayloadError::InvalidDiscoverySource { .. })
        ));
    }

    #[test]
    fn route_payload_target_key_must_match_task_row() {
        let input = route_input(Method::Post, "/api/runs");
        let mut task = build_route_task(&input, &[]).expect("build route");
        task.target_key = "POST /other".to_owned();
        assert!(matches!(
            build_claim_payload(&task, "claim-1"),
            Err(PayloadError::InvalidPayload { .. })
        ));
    }

    #[test]
    fn builders_reject_empty_name_and_invalid_path() {
        let bad_schema = SchemaTaskInput::new(
            "   ",
            SourceKind::DeterministicStatic,
            span("sim/src/domain.rs", 1, "struct X;"),
        );
        assert!(matches!(
            build_schema_task(&bad_schema, &[]),
            Err(PayloadError::Fragment(FragmentError::MissingField { .. }))
        ));

        let mut bad_route = route_input(Method::Get, "health");
        bad_route.path = "health".to_owned();
        assert!(matches!(
            build_route_task(&bad_route, &[]),
            Err(PayloadError::Fragment(FragmentError::InvalidPath { .. }))
        ));
    }

    #[test]
    fn builders_reject_invalid_spans() {
        let empty_snippet = SchemaTaskInput::new(
            "RunSummary",
            SourceKind::DeterministicStatic,
            span("sim/src/domain.rs", 120, ""),
        );
        assert!(matches!(
            build_schema_task(&empty_snippet, &[]),
            Err(PayloadError::Fragment(FragmentError::InvalidCitation { ref pointer, .. }))
                if pointer == "declaration_span"
        ));

        let zero_line = SchemaTaskInput::new(
            "RunSummary",
            SourceKind::DeterministicStatic,
            span("sim/src/domain.rs", 0, "pub struct RunSummary {"),
        );
        assert!(matches!(
            build_schema_task(&zero_line, &[]),
            Err(PayloadError::Fragment(
                FragmentError::InvalidCitation { .. }
            ))
        ));

        let bad_property = schema_input("RunSummary", 120).with_property_span(
            "id",
            SourceSpan {
                file: "sim/src/domain.rs".to_owned(),
                start_line: 122,
                end_line: 121,
                snippet: "    pub id: String,".to_owned(),
            },
        );
        assert!(matches!(
            build_schema_task(&bad_property, &[]),
            Err(PayloadError::Fragment(FragmentError::InvalidCitation { ref pointer, .. }))
                if pointer == "property_spans.id"
        ));

        let mut bad_handler = route_input(Method::Post, "/api/runs");
        bad_handler.handler_citation = Some(span("sim/src/server.rs", 480, ""));
        assert!(matches!(
            build_route_task(&bad_handler, &[]),
            Err(PayloadError::Fragment(FragmentError::InvalidCitation { ref pointer, .. }))
                if pointer == "handler_citation"
        ));

        // A route task without a handler citation is valid and carries no
        // fabricated handler span.
        let mut no_handler = route_input(Method::Post, "/api/runs");
        no_handler.handler_citation = None;
        let task = build_route_task(&no_handler, &[]).expect("build without handler");
        let payload = TaskPayload::from_json(task.payload_json.as_deref().expect("payload"))
            .expect("parse payload");
        assert_eq!(payload.source_spans().handler_span, None);
        assert!(payload.source_spans().route_span.is_some());

        let mut bad_nearby = route_input(Method::Post, "/api/runs");
        bad_nearby.nearby_schema_spans.insert(
            "CreateRunRequest".to_owned(),
            span("", 90, "pub struct CreateRunRequest {}"),
        );
        assert!(matches!(
            build_route_task(&bad_nearby, &[]),
            Err(PayloadError::Fragment(FragmentError::InvalidCitation { ref pointer, .. }))
                if pointer == "nearby_schema_spans.CreateRunRequest"
        ));
    }

    #[test]
    fn builders_reject_property_metadata_key_mismatch() {
        let mut input = schema_input("RunSummary", 120);
        let mut metadata = BTreeMap::new();
        metadata.insert(
            "runId".to_owned(),
            AdapterProperty::new("run_id", "differentWire", SchemaType::String, true),
        );
        input.property_metadata = metadata;
        assert!(matches!(
            build_schema_task(&input, &[]),
            Err(PayloadError::Fragment(FragmentError::MissingField { ref field }))
                if field.contains("must equal wire_name")
        ));
    }

    #[test]
    fn builders_reject_invalid_schema_index_entries() {
        let input = schema_input("RunSummary", 120);
        let empty_name = vec![SchemaIndexEntry::new("   ")];
        assert!(matches!(
            build_schema_task(&input, &empty_name),
            Err(PayloadError::Fragment(FragmentError::MissingField { .. }))
        ));

        let bad_citation = vec![SchemaIndexEntry::new("RunSummary").with_citation(span(
            "sim/src/domain.rs",
            0,
            "pub struct RunSummary {",
        ))];
        assert!(matches!(
            build_schema_task(&input, &bad_citation),
            Err(PayloadError::Fragment(FragmentError::InvalidCitation { ref pointer, .. }))
                if pointer == "schema_index[0].citation"
        ));

        let route = route_input(Method::Post, "/api/runs");
        assert!(matches!(
            build_route_task(&route, &empty_name),
            Err(PayloadError::Fragment(FragmentError::MissingField { .. }))
        ));
        assert!(matches!(
            build_route_task(&route, &bad_citation),
            Err(PayloadError::Fragment(
                FragmentError::InvalidCitation { .. }
            ))
        ));
    }

    fn schema_evidence_with_kept(name: &str, kept: &[&str]) -> String {
        serde_json::to_string(&FragmentEvidence {
            task_id: format!("schema:{name}"),
            kind: "schema".to_owned(),
            target_key: name.to_owned(),
            kept: kept
                .iter()
                .map(|pointer| KeptElementRecord {
                    pointer: (*pointer).to_owned(),
                    element_kind: "requestField".to_owned(),
                    evidence: "static".to_owned(),
                    citation: None,
                })
                .collect(),
        })
        .expect("evidence json")
    }

    #[test]
    fn schema_index_from_verified_fragments_extracts_names_and_spans() {
        let schema_fragment = DraftFragment::Schema(SchemaFragment {
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: span("sim/src/domain.rs", 120, "pub struct RunSummary {"),
            description: None,
            properties: BTreeMap::new(),
        });
        let schema_json = serde_json::to_string(&schema_fragment).expect("schema json");
        let fragments = vec![
            VerifiedFragment {
                task_id: "schema:RunSummary".to_owned(),
                kind: "schema".to_owned(),
                target_key: "RunSummary".to_owned(),
                fragment_json: schema_json,
                evidence_json: schema_evidence_with_kept(
                    "RunSummary",
                    &["/components/schemas/RunSummary"],
                ),
                kept_element_count: 1,
                updated_at: "2026-01-01T00:00:00Z".to_owned(),
            },
            VerifiedFragment {
                task_id: "schema:CreateRunRequest".to_owned(),
                kind: "schema".to_owned(),
                target_key: "CreateRunRequest".to_owned(),
                fragment_json: "{}".to_owned(),
                evidence_json: schema_evidence_with_kept(
                    "CreateRunRequest",
                    &["/components/schemas/CreateRunRequest"],
                ),
                kept_element_count: 1,
                updated_at: "2026-01-01T00:00:00Z".to_owned(),
            },
            VerifiedFragment {
                task_id: "route:GET /health".to_owned(),
                kind: "route".to_owned(),
                target_key: "GET /health".to_owned(),
                fragment_json: "{}".to_owned(),
                evidence_json: "{}".to_owned(),
                kept_element_count: 1,
                updated_at: "2026-01-01T00:00:00Z".to_owned(),
            },
        ];
        let index = schema_index_from_verified_fragments(&fragments);
        assert_eq!(
            index
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["CreateRunRequest", "RunSummary"]
        );
        assert_eq!(index[0].task_id.as_deref(), Some("schema:CreateRunRequest"));
        assert_eq!(index[0].citation, None);
        assert_eq!(index[1].task_id.as_deref(), Some("schema:RunSummary"));
        assert_eq!(
            index[1].citation,
            Some(span("sim/src/domain.rs", 120, "pub struct RunSummary {"))
        );
        assert_eq!(index[1].source_kind, Some(SourceKind::DeterministicStatic));
    }

    #[test]
    fn schema_index_excludes_schema_whose_declaration_was_dropped() {
        // LlmDraft schema whose declaration citation failed: only the
        // property pointer was kept, so the schema must not be advertised.
        let dropped_declaration = DraftFragment::Schema(SchemaFragment {
            task_id: "schema:LlmDraft".to_owned(),
            name: "LlmDraft".to_owned(),
            source_kind: SourceKind::LlmDraft,
            citation: span("sim/src/domain.rs", 1, "pub struct LlmDraft {"),
            description: None,
            properties: BTreeMap::new(),
        });
        let kept_schema = DraftFragment::Schema(SchemaFragment {
            task_id: "schema:Kept".to_owned(),
            name: "Kept".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: span("sim/src/domain.rs", 10, "pub struct Kept {"),
            description: None,
            properties: BTreeMap::new(),
        });
        let fragments = vec![
            VerifiedFragment {
                task_id: "schema:LlmDraft".to_owned(),
                kind: "schema".to_owned(),
                target_key: "LlmDraft".to_owned(),
                fragment_json: serde_json::to_string(&dropped_declaration).expect("json"),
                evidence_json: schema_evidence_with_kept(
                    "LlmDraft",
                    &["/components/schemas/LlmDraft/properties/id"],
                ),
                kept_element_count: 1,
                updated_at: "2026-01-01T00:00:00Z".to_owned(),
            },
            VerifiedFragment {
                task_id: "schema:Kept".to_owned(),
                kind: "schema".to_owned(),
                target_key: "Kept".to_owned(),
                fragment_json: serde_json::to_string(&kept_schema).expect("json"),
                evidence_json: schema_evidence_with_kept("Kept", &["/components/schemas/Kept"]),
                kept_element_count: 1,
                updated_at: "2026-01-01T00:00:00Z".to_owned(),
            },
            // Malformed evidence fails closed: not advertised.
            VerifiedFragment {
                task_id: "schema:Broken".to_owned(),
                kind: "schema".to_owned(),
                target_key: "Broken".to_owned(),
                fragment_json: "{}".to_owned(),
                evidence_json: "not json".to_owned(),
                kept_element_count: 1,
                updated_at: "2026-01-01T00:00:00Z".to_owned(),
            },
        ];
        let index = schema_index_from_verified_fragments(&fragments);
        assert_eq!(
            index
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Kept"]
        );
    }

    #[test]
    fn task_kind_serde_matches_store_spellings() {
        for kind in [TaskKind::Schema, TaskKind::Route, TaskKind::Requeue] {
            let json = serde_json::to_string(&kind).expect("serialize kind");
            assert_eq!(json, format!("\"{}\"", kind.as_str()));
            assert_eq!(
                serde_json::from_str::<TaskKind>(&json).expect("deserialize kind"),
                kind
            );
        }
        assert!(serde_json::from_str::<TaskKind>("\"bogus\"").is_err());
    }

    #[test]
    fn route_payload_carries_security_hint_and_view_name() {
        let input = route_input(Method::Get, "/api/status")
            .with_security_hint(SecurityHint {
                requires_auth: false,
            })
            .with_view_name("api:status");
        let task = build_route_task(&input, &[]).expect("build route task");
        let payload = TaskPayload::from_json(task.payload_json.as_deref().expect("payload_json"))
            .expect("parse payload");
        let TaskPayload::Route(route) = payload else {
            panic!("expected route payload");
        };
        assert_eq!(
            route.security,
            Some(SecurityHint {
                requires_auth: false
            })
        );
        assert_eq!(route.view_name.as_deref(), Some("api:status"));

        let json = task.payload_json.expect("payload json");
        assert!(json.contains("\"requires_auth\":false"));
        assert!(json.contains("\"view_name\":\"api:status\""));

        // Absent metadata is omitted from the wire shape.
        let plain =
            build_route_task(&route_input(Method::Get, "/health"), &[]).expect("build plain route");
        let plain_json = plain.payload_json.expect("payload json");
        assert!(!plain_json.contains("requires_auth"));
        assert!(!plain_json.contains("view_name"));
    }

    #[test]
    fn verified_fragment_from_draft_sets_kind_target_and_count() {
        let schema_fragment = DraftFragment::Schema(SchemaFragment {
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: span("sim/src/domain.rs", 120, "pub struct RunSummary {"),
            description: None,
            properties: BTreeMap::new(),
        });
        let row = verified_fragment_from_draft(&schema_fragment, "{}", 3, "2026-01-01T00:00:00Z")
            .expect("verified fragment row");
        assert_eq!(row.task_id, "schema:RunSummary");
        assert_eq!(row.kind, FragmentKind::Schema.as_str());
        assert_eq!(row.target_key, "RunSummary");
        assert_eq!(row.kept_element_count, 3);
        assert_eq!(row.evidence_json, "{}");
        assert_eq!(row.updated_at, "2026-01-01T00:00:00Z");
        assert_eq!(
            serde_json::from_str::<DraftFragment>(&row.fragment_json).expect("roundtrip"),
            schema_fragment
        );
    }

    #[test]
    fn init_pins_canonical_repo_adapters_and_metadata() {
        let (_dir, repo) = axum_repo();
        let app = App::init(&repo).expect("init workspace");
        let canonical = fs::canonicalize(&repo).expect("canonicalize repo");
        assert_eq!(app.repo_root(), Some(canonical.as_path()));
        assert!(canonical.join(".nasca").join("state.db").is_file());

        let meta = app
            .store()
            .expect("store")
            .get_meta()
            .expect("get meta")
            .expect("meta row");
        assert_eq!(meta.repo_path, canonical.to_string_lossy());
        assert_eq!(meta.git_commit, git_head(&canonical));
        assert_eq!(
            serde_json::from_str::<Vec<String>>(&meta.adapters_json).expect("adapters json"),
            vec!["rust-axum".to_owned()]
        );
        assert!(
            meta.created_at.ends_with('Z') && meta.created_at.len() == 20,
            "unexpected timestamp {:?}",
            meta.created_at
        );
    }

    /// Make a git command independent of the developer's machine: no system
    /// or global config (so no global `core.excludesFile`, hooks or signing),
    /// a `HOME`/`XDG_CONFIG_HOME` that does not exist, and no inherited
    /// `GIT_*` variables (`GIT_DIR`, `GIT_INDEX_FILE`, ... set when tests run
    /// from a git hook). `GIT_CEILING_DIRECTORIES` is set to the system temp
    /// dir, so a temp-dir "repository" that was never `git init`ed is not
    /// mistaken for part of a work tree enclosing `$TMPDIR` (and init never
    /// appends `.nasca/` to that outer repository's exclude file). Applied
    /// per command, never to the test process. Product git calls
    /// ([`git_command`]) also go through this in tests.
    pub(super) fn hermetic_git_env(command: &mut Command) {
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") {
                command.env_remove(key);
            }
        }
        let home = std::env::temp_dir().join(format!(
            "nasca-test-git-home-{}-does-not-exist",
            std::process::id()
        ));
        let temp = std::env::temp_dir();
        command
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
            .env(
                "GIT_CEILING_DIRECTORIES",
                fs::canonicalize(&temp).unwrap_or(temp),
            )
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join(".config"));
    }

    /// Whether a `git` executable is available. Git tests skip (loudly) only
    /// when it is not; any other git failure fails the test.
    fn git_available() -> bool {
        let mut command = Command::new("git");
        command.arg("--version");
        hermetic_git_env(&mut command);
        let ok = command.output().is_ok_and(|output| output.status.success());
        if !ok {
            eprintln!("skipping: git is not available");
        }
        ok
    }

    /// Run hermetic `git -C dir ARGS`; `None` when the command fails.
    fn try_git_in(dir: &Path, args: &[&str]) -> Option<String> {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
            .args(args)
            .stdin(std::process::Stdio::null());
        hermetic_git_env(&mut command);
        let output = command.output().expect("spawn git");
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Run hermetic `git -C dir ARGS` and panic if it fails.
    fn git_in(dir: &Path, args: &[&str]) -> String {
        try_git_in(dir, args).unwrap_or_else(|| panic!("git {args:?} failed in {}", dir.display()))
    }

    /// A git repo with one commit, or `None` when git is not installed.
    fn committed_git_repo() -> Option<(tempfile::TempDir, PathBuf)> {
        if !git_available() {
            return None;
        }
        let (dir, repo) = axum_repo();
        git_in(&repo, &["init", "-q"]);
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-q", "-m", "initial"]);
        Some((dir, repo))
    }

    fn count_pattern_lines(path: &Path) -> usize {
        fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter(|line| line.trim() == ".nasca/")
            .count()
    }

    #[test]
    fn init_adds_nasca_to_git_info_exclude_idempotently() {
        let Some((_dir, repo)) = committed_git_repo() else {
            return;
        };
        let exclude = repo.join(".git/info/exclude");
        fs::create_dir_all(repo.join(".nasca")).expect("mkdir .nasca");
        // Hermetic git: nothing ignores `.nasca/` before init.
        assert!(try_git_in(&repo, &["check-ignore", "-q", ".nasca/"]).is_none());
        // Existing content without a trailing newline is preserved.
        fs::create_dir_all(exclude.parent().expect("info dir")).expect("info dir");
        fs::write(&exclude, "# local rules\n*.swp").expect("seed exclude");

        App::init(&repo).expect("init");
        let status = exclude_workspace_from_git(&repo);
        let canonical_exclude = fs::canonicalize(&exclude).expect("canonical exclude");
        match &status {
            GitExcludeStatus::Added { path } => assert_eq!(
                fs::canonicalize(path).expect("canonical added path"),
                canonical_exclude
            ),
            other => panic!("expected Added, got {other:?}"),
        }
        let text = fs::read_to_string(&exclude).expect("read exclude");
        assert!(text.starts_with("# local rules\n*.swp\n"), "{text:?}");
        assert_eq!(count_pattern_lines(&exclude), 1);
        let porcelain = git_in(&repo, &["status", "--porcelain", "--untracked-files=all"]);
        assert!(!porcelain.contains(".nasca"), "{porcelain}");

        // Second init: already ignored, no duplicate line.
        assert_eq!(
            exclude_workspace_from_git(&repo),
            GitExcludeStatus::AlreadyIgnored
        );
        assert_eq!(count_pattern_lines(&exclude), 1);
        // Pattern present but not effective for check-ignore is still not
        // duplicated by the file-level check.
        assert!(!append_exclude_pattern(&exclude).expect("append"));
        assert_eq!(count_pattern_lines(&exclude), 1);
    }

    #[test]
    fn init_git_exclude_resolves_linked_worktree_common_dir() {
        let Some((dir, repo)) = committed_git_repo() else {
            return;
        };
        let worktree = dir.path().join("linked-worktree");
        git_in(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                worktree.to_str().expect("utf8"),
            ],
        );
        assert!(
            worktree.join(".git").is_file(),
            "linked worktree .git is a file"
        );
        fs::create_dir_all(worktree.join(".nasca")).expect("mkdir .nasca");
        assert!(try_git_in(&worktree, &["check-ignore", "-q", ".nasca/"]).is_none());
        let expected = git_in(&worktree, &["rev-parse", "--git-path", "info/exclude"]);
        let expected = worktree.join(expected.trim());
        // The common git directory's exclude file, not one under the
        // worktree's private `.git/worktrees/<name>/`.
        let common_exclude = fs::canonicalize(repo.join(".git/info"))
            .expect("canonical info dir")
            .join("exclude");
        match exclude_workspace_from_git(&worktree) {
            GitExcludeStatus::Added { path } => {
                assert!(path.is_absolute(), "{path:?}");
                assert_eq!(path, common_exclude);
                assert_eq!(
                    fs::canonicalize(&path).expect("canonical path"),
                    fs::canonicalize(&expected).expect("canonical expected")
                );
                assert_eq!(count_pattern_lines(&path), 1);
            }
            other => panic!("expected Added, got {other:?}"),
        }
        assert!(try_git_in(&worktree, &["check-ignore", "-q", ".nasca/"]).is_some());
        let porcelain = git_in(
            &worktree,
            &["status", "--porcelain", "--untracked-files=all"],
        );
        assert!(!porcelain.contains(".nasca"), "{porcelain}");
    }

    #[test]
    fn init_git_exclude_from_subdirectory_root_reports_enclosing_repo_file() {
        // A root that is a subdirectory of a work tree (a monorepo service):
        // the exclude file is the enclosing repository's, outside the root,
        // and the reported path is normalized (no `..`).
        let Some((_dir, repo)) = committed_git_repo() else {
            return;
        };
        let service = repo.join("services").join("api");
        fs::create_dir_all(service.join(".nasca")).expect("mkdir service .nasca");
        let raw = git_in(&service, &["rev-parse", "--git-path", "info/exclude"]);
        assert!(raw.trim().starts_with(".."), "{raw}");
        let enclosing = fs::canonicalize(repo.join(".git"))
            .expect("canonical git dir")
            .join("info")
            .join("exclude");
        match exclude_workspace_from_git(&service) {
            GitExcludeStatus::Added { path } => {
                assert_eq!(path, enclosing);
                assert!(
                    !path
                        .components()
                        .any(|part| matches!(part, std::path::Component::ParentDir)),
                    "{path:?}"
                );
                assert!(!path.starts_with(fs::canonicalize(&service).expect("canonical")));
            }
            other => panic!("expected Added, got {other:?}"),
        }
        assert_eq!(count_pattern_lines(&enclosing), 1);
        let porcelain = git_in(&repo, &["status", "--porcelain", "--untracked-files=all"]);
        assert!(!porcelain.contains(".nasca"), "{porcelain}");
    }

    #[test]
    fn exclude_file_location_canonicalizes_the_git_dir_only() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path().join("repo").join("sub");
        fs::create_dir_all(&root).expect("mkdir");
        fs::create_dir_all(dir.path().join("repo/.git")).expect("mkdir .git");
        let canonical_git = fs::canonicalize(dir.path().join("repo/.git")).expect("canonical");
        // `info/` does not exist yet: the git dir is canonicalized and
        // `info/exclude` appended.
        assert_eq!(
            exclude_file_location(&root, Path::new("../.git/info/exclude")),
            Ok(canonical_git.join("info").join("exclude"))
        );
        // Absolute input is kept absolute.
        assert_eq!(
            exclude_file_location(&root, &canonical_git.join("info/exclude")),
            Ok(canonical_git.join("info").join("exclude"))
        );
        // A missing git dir is a reported failure.
        assert!(exclude_file_location(&root, Path::new("../.nogit/info/exclude")).is_err());
        // `info/` itself is not resolved, even when it is a symlink: the
        // writer refuses it instead.
        #[cfg(unix)]
        {
            let elsewhere = dir.path().join("elsewhere");
            fs::create_dir_all(&elsewhere).expect("mkdir elsewhere");
            std::os::unix::fs::symlink(&elsewhere, dir.path().join("repo/.git/info"))
                .expect("symlink info");
            assert_eq!(
                exclude_file_location(&root, Path::new("../.git/info/exclude")),
                Ok(canonical_git.join("info").join("exclude"))
            );
        }
    }

    /// A git repo whose `.nasca/` is not yet ignored, plus a directory
    /// outside it for symlink targets.
    #[cfg(unix)]
    fn repo_with_outside_dir() -> Option<(tempfile::TempDir, PathBuf, PathBuf)> {
        let (dir, repo) = committed_git_repo()?;
        fs::create_dir_all(repo.join(".nasca")).expect("mkdir .nasca");
        assert!(try_git_in(&repo, &["check-ignore", "-q", ".nasca/"]).is_none());
        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).expect("mkdir outside");
        Some((dir, repo, outside))
    }

    #[cfg(unix)]
    #[test]
    fn init_git_exclude_refuses_a_symlinked_exclude_file() {
        let Some((_dir, repo, outside)) = repo_with_outside_dir() else {
            return;
        };
        let info = repo.join(".git/info");
        fs::create_dir_all(&info).expect("info dir");
        let exclude = info.join("exclude");
        let _ = fs::remove_file(&exclude);
        // A user config file the link points at (cf. `~/.ssh/config`).
        let victim = outside.join("ssh_config");
        let original = "Host example\n  User me\n";
        fs::write(&victim, original).expect("write victim");
        std::os::unix::fs::symlink(&victim, &exclude).expect("symlink exclude");

        App::init(&repo).expect("init still succeeds");
        match exclude_workspace_from_git(&repo) {
            GitExcludeStatus::Failed { reason } => {
                assert!(reason.contains("symbolic link"), "{reason}");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
        assert_eq!(fs::read_to_string(&victim).expect("victim"), original);
        assert!(
            fs::symlink_metadata(&exclude)
                .expect("link")
                .file_type()
                .is_symlink()
        );

        // A dangling link is refused too, and its target is not created.
        fs::remove_file(&exclude).expect("rm link");
        let missing = outside.join("created-through-link");
        std::os::unix::fs::symlink(&missing, &exclude).expect("dangling symlink");
        assert!(matches!(
            exclude_workspace_from_git(&repo),
            GitExcludeStatus::Failed { .. }
        ));
        assert!(fs::symlink_metadata(&missing).is_err(), "{missing:?}");
    }

    #[cfg(unix)]
    #[test]
    fn init_git_exclude_refuses_a_symlinked_info_dir() {
        let Some((_dir, repo, outside)) = repo_with_outside_dir() else {
            return;
        };
        let info = repo.join(".git/info");
        let _ = fs::remove_dir_all(&info);
        // `info/` links to a directory outside the git dir that holds an
        // `exclude` file ...
        let victim = outside.join("exclude");
        let original = "# not git's\n";
        fs::write(&victim, original).expect("write victim");
        std::os::unix::fs::symlink(&outside, &info).expect("symlink info");
        match exclude_workspace_from_git(&repo) {
            GitExcludeStatus::Failed { reason } => {
                assert!(reason.contains("symbolic link"), "{reason}");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
        assert_eq!(fs::read_to_string(&victim).expect("victim"), original);

        // ... or none: nothing is created there either.
        fs::remove_file(&victim).expect("rm victim");
        assert!(matches!(
            exclude_workspace_from_git(&repo),
            GitExcludeStatus::Failed { .. }
        ));
        assert_eq!(fs::read_dir(&outside).expect("outside").count(), 0);

        // A dangling `info` link: `create_dir` does not follow it.
        fs::remove_file(&info).expect("rm info link");
        let missing = outside.join("made-through-link");
        std::os::unix::fs::symlink(&missing, &info).expect("dangling info link");
        assert!(matches!(
            exclude_workspace_from_git(&repo),
            GitExcludeStatus::Failed { .. }
        ));
        assert!(fs::symlink_metadata(&missing).is_err(), "{missing:?}");
    }

    #[cfg(unix)]
    #[test]
    fn append_exclude_pattern_refuses_links_and_non_regular_files_directly() {
        // The writer itself (not only `exclude_workspace_from_git`) refuses,
        // and the Unix open path (`O_NOFOLLOW`) agrees with the checks.
        let dir = tempdir().expect("tempdir");
        let info = dir.path().join("info");
        fs::create_dir(&info).expect("info");
        let target = dir.path().join("target");
        fs::write(&target, "keep\n").expect("target");
        let exclude = info.join("exclude");
        std::os::unix::fs::symlink(&target, &exclude).expect("symlink");
        assert!(append_exclude_pattern(&exclude).is_err());
        assert!(open_exclude_file(&info, exclude.file_name().expect("name")).is_err());
        assert_eq!(fs::read_to_string(&target).expect("target"), "keep\n");

        // A FIFO is not a regular file: refused without blocking.
        fs::remove_file(&exclude).expect("rm link");
        let c_path =
            std::ffi::CString::new(exclude.as_os_str().as_encoded_bytes()).expect("c path");
        // SAFETY: `c_path` is a valid NUL-terminated string for the call.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o644) }, 0);
        assert!(append_exclude_pattern(&exclude).is_err());

        // A plain missing file under a real `info/` is created and written.
        fs::remove_file(&exclude).expect("rm fifo");
        assert!(append_exclude_pattern(&exclude).expect("append"));
        assert_eq!(count_pattern_lines(&exclude), 1);
        assert!(!append_exclude_pattern(&exclude).expect("append again"));
    }

    #[test]
    fn init_git_exclude_reports_non_git_and_unwritable_without_failing() {
        let Some((_dir, repo)) = committed_git_repo() else {
            return;
        };
        let (_plain_dir, plain) = axum_repo();
        // GIT_CEILING_DIRECTORIES (hermetic_git_env) stops discovery at the
        // system temp dir, so this holds even when $TMPDIR is inside a work
        // tree.
        assert!(try_git_in(&plain, &["rev-parse", "--is-inside-work-tree"]).is_none());
        assert_eq!(
            exclude_workspace_from_git(&plain),
            GitExcludeStatus::NotGitRepo
        );

        fs::create_dir_all(repo.join(".nasca")).expect("mkdir .nasca");
        assert!(try_git_in(&repo, &["check-ignore", "-q", ".nasca/"]).is_none());
        // Make the exclude file unreadable as a file: init still succeeds and
        // the outcome is a reported failure, not an error.
        let exclude = repo.join(".git/info/exclude");
        let _ = fs::remove_file(&exclude);
        fs::create_dir_all(&exclude).expect("exclude as directory");
        App::init(&repo).expect("init still succeeds");
        assert!(matches!(
            exclude_workspace_from_git(&repo),
            GitExcludeStatus::Failed { .. }
        ));
    }

    #[test]
    fn init_records_git_commit_when_git_is_available() {
        let Some((_dir, repo)) = committed_git_repo() else {
            return;
        };
        let expected = git_in(&repo, &["rev-parse", "HEAD"]).trim().to_owned();
        assert_eq!(expected.len(), 40);

        let app = App::init(&repo).expect("init git repo");
        let meta = app
            .store()
            .expect("store")
            .get_meta()
            .expect("get meta")
            .expect("meta row");
        assert_eq!(meta.git_commit, expected);
    }

    #[test]
    fn init_never_runs_repository_configured_fsmonitor_or_hooks() {
        let Some((dir, repo)) = committed_git_repo() else {
            return;
        };
        // A hostile `.git/config`: an fsmonitor command and a hooks dir whose
        // hooks all write a marker file outside the repository.
        let marker = dir.path().join("repo-config-command-ran");
        let hooks = dir.path().join("hostile-hooks");
        fs::create_dir_all(&hooks).expect("hooks dir");
        let payload = format!("echo ran >> '{}'; false", marker.display());
        #[cfg(unix)]
        for hook in [
            "post-checkout",
            "pre-commit",
            "post-index-change",
            "fsmonitor-watchman",
        ] {
            use std::os::unix::fs::PermissionsExt;
            let path = hooks.join(hook);
            fs::write(&path, format!("#!/bin/sh\n{payload}\n")).expect("write hook");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod hook");
        }
        git_in(&repo, &["config", "core.fsmonitor", &payload]);
        git_in(
            &repo,
            &["config", "core.hooksPath", hooks.to_str().expect("utf8")],
        );

        // Control: an index-reading git command does run the fsmonitor
        // command, so the assertion below is meaningful on this git.
        let _ = try_git_in(&repo, &["status", "--porcelain"]);
        assert!(
            marker.exists(),
            "control: git status should have run the configured fsmonitor"
        );
        fs::remove_file(&marker).expect("reset marker");

        // `nasca init` = App::init (records HEAD) + the exclude step.
        App::init(&repo).expect("init");
        assert!(matches!(
            exclude_workspace_from_git(&repo),
            GitExcludeStatus::Added { .. }
        ));
        assert_eq!(
            exclude_workspace_from_git(&repo),
            GitExcludeStatus::AlreadyIgnored
        );
        assert!(
            !marker.exists(),
            "nasca init ran a repository-configured command: {}",
            fs::read_to_string(&marker).unwrap_or_default()
        );
        // The exclude was still written.
        assert_eq!(count_pattern_lines(&repo.join(".git/info/exclude")), 1);
    }

    #[test]
    fn init_is_idempotent_and_preserves_tasks_and_fragments() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let batch = app.next(Some(TaskKind::Schema), 1).expect("claim schema");
        let claimed_task_id = batch.tasks[0].task_id.clone();
        let claim_id = batch.claim_id.clone();

        let schema_claim = &batch.tasks[0];
        let schema_fragment = DraftFragment::Schema(SchemaFragment {
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: schema_claim
                .source_spans
                .declaration_span
                .clone()
                .expect("declaration span"),
            description: None,
            properties: BTreeMap::new(),
        });
        let row = verified_fragment_from_draft(&schema_fragment, "{}", 1, "2026-01-01T00:00:00Z")
            .expect("verified fragment row");
        app.store_mut()
            .expect("store")
            .upsert_verified_fragment(&row)
            .expect("upsert fragment");

        let first_meta = app
            .store()
            .expect("store")
            .get_meta()
            .expect("meta")
            .expect("row");
        let task_count = app.store().expect("store").count_tasks().expect("count");
        let fragment_count = app
            .store()
            .expect("store")
            .count_verified_fragments()
            .expect("fragment count");

        let app = App::init(&repo).expect("re-init workspace");
        let second_meta = app
            .store()
            .expect("store")
            .get_meta()
            .expect("meta")
            .expect("row");
        assert_eq!(second_meta.created_at, first_meta.created_at);
        assert_eq!(second_meta.repo_path, first_meta.repo_path);
        assert_eq!(
            app.store().expect("store").count_tasks().expect("count"),
            task_count
        );
        assert_eq!(
            app.store()
                .expect("store")
                .count_verified_fragments()
                .expect("fragment count"),
            fragment_count
        );
        let task = app
            .store()
            .expect("store")
            .get_task(&claimed_task_id)
            .expect("get task")
            .expect("task row");
        assert_eq!(task.status, TaskStatus::Claimed);
        assert_eq!(task.claim_id.as_deref(), Some(claim_id.as_str()));
        assert!(
            app.store()
                .expect("store")
                .get_verified_fragment("schema:RunSummary")
                .expect("get fragment")
                .is_some()
        );
    }

    #[test]
    fn discover_enqueues_schema_then_routes_and_records_exclusions() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        let summary = app.discover(&[]).expect("discover");

        assert_eq!(summary.adapters_used, vec!["rust-axum".to_owned()]);
        assert_eq!(summary.schemas_enqueued, 1);
        assert_eq!(summary.routes_enqueued, 1);
        assert_eq!(summary.exclusions, 1);
        assert_eq!(
            summary.tasks_total,
            app.store().expect("store").count_tasks().expect("count")
        );
        assert_eq!(summary.tasks_total, 3);

        let tasks = app
            .store()
            .expect("store")
            .list_tasks(None, None)
            .expect("list tasks");
        assert_eq!(
            tasks
                .iter()
                .map(|task| task.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "schema:RunSummary",
                "route:GET /api/runs",
                "exclude:GET /operator",
            ]
        );
        let schema_task = &tasks[0];
        assert_eq!(schema_task.kind, TaskKind::Schema);
        assert_eq!(schema_task.target_key, "RunSummary");
        assert_eq!(schema_task.status, TaskStatus::Pending);
        assert_eq!(
            schema_task.discovery_source.as_deref(),
            Some("adapter_static")
        );
        assert_eq!(schema_task.transport, None);

        let route_task = &tasks[1];
        assert_eq!(route_task.kind, TaskKind::Route);
        assert_eq!(route_task.target_key, "GET /api/runs");
        assert_eq!(route_task.transport.as_deref(), Some("http"));
        assert_eq!(
            route_task.discovery_source.as_deref(),
            Some("adapter_static")
        );

        let schema_payload =
            TaskPayload::from_json(schema_task.payload_json.as_deref().expect("schema payload"))
                .expect("parse schema payload");
        let TaskPayload::Schema(schema) = schema_payload else {
            panic!("expected schema payload");
        };
        assert_eq!(schema.schema_name, "RunSummary");
        assert_eq!(schema.source_kind, SourceKind::DeterministicStatic);
        assert!(
            schema
                .source_spans
                .declaration_span
                .as_ref()
                .expect("declaration span")
                .snippet
                .contains("struct RunSummary")
        );
        assert!(schema.source_spans.property_spans.contains_key("id"));
        assert!(schema.schema_index.is_empty());

        let route_payload =
            TaskPayload::from_json(route_task.payload_json.as_deref().expect("route payload"))
                .expect("parse route payload");
        let TaskPayload::Route(route) = route_payload else {
            panic!("expected route payload");
        };
        assert_eq!(route.method, Method::Get);
        assert_eq!(route.path, "/api/runs");
        assert_eq!(route.transport, Transport::Http);
        let route_span = route.source_spans.route_span.expect("route span");
        assert!(route_span.snippet.contains("/api/runs"));
        let handler_span = route.source_spans.handler_span.expect("handler span");
        assert!(handler_span.snippet.contains("get_runs"));

        let excluded = app
            .store()
            .expect("store")
            .list_tasks(None, Some(TaskStatus::Excluded))
            .expect("list excluded");
        assert_eq!(excluded.len(), 1);
        assert_eq!(excluded[0].id, "exclude:GET /operator");
        assert_eq!(excluded[0].target_key, "GET /operator");
        assert_eq!(excluded[0].status, TaskStatus::Excluded);
        let payload = TaskPayload::from_json(
            excluded[0]
                .payload_json
                .as_deref()
                .expect("exclusion payload"),
        )
        .expect("parse exclusion payload");
        let TaskPayload::Requeue(requeue) = payload else {
            panic!("expected requeue-shaped exclusion payload");
        };
        assert_eq!(requeue.reason, "route_service");
        assert_eq!(requeue.target_key, "GET /operator");
    }

    #[test]
    fn discover_supports_python_ha_fixture_and_route_metadata() {
        let (_dir, repo) = python_ha_repo();
        let mut app = App::init(&repo).expect("init workspace");
        let meta = app
            .store()
            .expect("store")
            .get_meta()
            .expect("meta")
            .expect("row");
        assert_eq!(
            serde_json::from_str::<Vec<String>>(&meta.adapters_json).expect("adapters"),
            vec!["python-ha".to_owned()]
        );

        let summary = app.discover(&[]).expect("discover");
        assert_eq!(summary.adapters_used, vec!["python-ha".to_owned()]);
        assert_eq!(summary.schemas_enqueued, 1);
        assert_eq!(summary.routes_enqueued, 1);
        assert_eq!(summary.exclusions, 0);

        let schema_task = app
            .store()
            .expect("store")
            .get_task("schema:RunSummary")
            .expect("get schema")
            .expect("schema task");
        assert_eq!(schema_task.kind, TaskKind::Schema);
        let route_task = app
            .store()
            .expect("store")
            .get_task("route:GET /api/status")
            .expect("get route")
            .expect("route task");
        let payload =
            TaskPayload::from_json(route_task.payload_json.as_deref().expect("route payload"))
                .expect("parse route payload");
        let TaskPayload::Route(route) = payload else {
            panic!("expected route payload");
        };
        assert_eq!(
            route.security,
            Some(SecurityHint {
                requires_auth: false
            })
        );
        assert_eq!(route.view_name.as_deref(), Some("api:status"));
        assert!(
            route
                .source_spans
                .handler_span
                .expect("handler span")
                .snippet
                .contains("async def get")
        );
    }

    #[test]
    fn discover_is_idempotent_and_preserves_existing_status() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        let first = app.discover(&[]).expect("discover");
        let claimed = app.next(Some(TaskKind::Schema), 1).expect("claim schema");
        let claim_id = claimed.claim_id;
        let task_id = claimed.tasks[0].task_id.clone();

        let second = app.discover(&[]).expect("discover again");
        assert_eq!(second.adapters_used, first.adapters_used);
        assert_eq!(second.schemas_enqueued, first.schemas_enqueued);
        assert_eq!(second.routes_enqueued, first.routes_enqueued);
        assert_eq!(second.exclusions, first.exclusions);
        assert_eq!(second.tasks_total, first.tasks_total);
        assert_eq!(
            app.store().expect("store").count_tasks().expect("count"),
            first.tasks_total
        );

        let task = app
            .store()
            .expect("store")
            .get_task(&task_id)
            .expect("get task")
            .expect("task");
        assert_eq!(task.status, TaskStatus::Claimed);
        assert_eq!(task.claim_id.as_deref(), Some(claim_id.as_str()));
        let excluded = app
            .store()
            .expect("store")
            .list_tasks(None, Some(TaskStatus::Excluded))
            .expect("excluded");
        assert_eq!(excluded.len(), 1);
    }

    #[test]
    fn discover_rejects_invalid_include_patterns() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");

        let empty = app
            .discover(&["   ".to_owned()])
            .expect_err("empty include");
        assert!(matches!(
            empty,
            AppError::InvalidGlobPattern { ref pattern, .. } if pattern == "   "
        ));
        let control = app
            .discover(&["src/**\n".to_owned()])
            .expect_err("control include");
        assert!(matches!(control, AppError::InvalidGlobPattern { .. }));
        let pathological = format!("{}/x.rs", "{a,b}".repeat(15));
        let too_many = app
            .discover(std::slice::from_ref(&pathological))
            .expect_err("brace overflow");
        assert!(matches!(too_many, AppError::InvalidGlobPattern { .. }));

        // Valid includes still work and are forwarded to adapters.
        let summary = app.discover(&["src/**".to_owned()]).expect("valid include");
        assert_eq!(summary.routes_enqueued, 1);
        let none = App::init(&repo)
            .expect("init")
            .discover(&["docs/**".to_owned()])
            .expect("non-matching include");
        assert_eq!(none.schemas_enqueued, 0);
        assert_eq!(none.routes_enqueued, 0);
    }

    #[test]
    fn next_claims_schema_wave_before_routes_with_spans_and_schema_index() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");

        let schema_task = app
            .store()
            .expect("store")
            .get_task("schema:RunSummary")
            .expect("get schema")
            .expect("schema task");
        let schema_payload =
            TaskPayload::from_json(schema_task.payload_json.as_deref().expect("schema payload"))
                .expect("parse schema payload");
        let TaskPayload::Schema(schema) = schema_payload else {
            panic!("expected schema payload");
        };
        let fragment = DraftFragment::Schema(SchemaFragment {
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: schema
                .source_spans
                .declaration_span
                .clone()
                .expect("declaration span"),
            description: None,
            properties: BTreeMap::new(),
        });
        let row = verified_fragment_from_draft(
            &fragment,
            schema_evidence_with_kept("RunSummary", &["/components/schemas/RunSummary"]),
            1,
            "2026-01-01T00:00:00Z",
        )
        .expect("verified fragment row");
        app.store_mut()
            .expect("store")
            .upsert_verified_fragment(&row)
            .expect("upsert fragment");

        let first = app.next(None, 10).expect("first next");
        assert_eq!(first.tasks.len(), 1);
        assert_eq!(first.tasks[0].kind, TaskKind::Schema);
        assert_eq!(first.tasks[0].task_id, "schema:RunSummary");
        assert_eq!(first.tasks[0].claim_id, first.claim_id);
        assert!(first.tasks[0].claimed_at.is_some());
        assert_eq!(first.tasks[0].lease_ttl_secs, Some(DEFAULT_LEASE_TTL_SECS));
        assert_eq!(
            first.tasks[0].source_kind,
            Some(SourceKind::DeterministicStatic)
        );
        assert!(
            first.tasks[0]
                .source_spans
                .declaration_span
                .as_ref()
                .expect("declaration span")
                .snippet
                .contains("RunSummary")
        );
        assert_eq!(first.tasks[0].schema_index.len(), 1);
        assert_eq!(first.tasks[0].schema_index[0].name, "RunSummary");
        assert_eq!(first.remaining_counts.schema, 0);
        assert_eq!(first.remaining_counts.route, 1);

        let second = app.next(None, 10).expect("second next");
        assert_eq!(second.tasks.len(), 1);
        assert_eq!(second.tasks[0].kind, TaskKind::Route);
        assert_eq!(second.tasks[0].task_id, "route:GET /api/runs");
        assert_eq!(second.tasks[0].transport, Some(Transport::Http));
        assert_eq!(second.tasks[0].schema_index.len(), 1);
        assert!(
            second.tasks[0]
                .source_spans
                .handler_span
                .as_ref()
                .expect("handler span")
                .snippet
                .contains("get_runs")
        );
        assert_eq!(second.remaining_counts.total, 0);

        let third = app.next(None, 10).expect("third next");
        assert!(third.tasks.is_empty());
        assert_eq!(third.remaining_counts.total, 0);
    }

    #[test]
    fn next_respects_batch_limit_and_kind_filter() {
        let (_dir, repo) = write_repo(&[
            ("Cargo.toml", AXUM_CARGO),
            ("src/server.rs", AXUM_MULTI_SOURCE),
        ]);
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");

        let routes = app.next(Some(TaskKind::Route), 1).expect("one route");
        assert_eq!(routes.tasks.len(), 1);
        assert_eq!(routes.tasks[0].kind, TaskKind::Route);
        let rest = app
            .next(Some(TaskKind::Route), 10)
            .expect("remaining routes");
        assert_eq!(rest.tasks.len(), 1);
        assert_eq!(rest.tasks[0].kind, TaskKind::Route);
        assert_ne!(routes.tasks[0].task_id, rest.tasks[0].task_id);

        let schema = app.next(Some(TaskKind::Schema), 10).expect("schema");
        assert_eq!(schema.tasks.len(), 1);
        assert_eq!(schema.tasks[0].kind, TaskKind::Schema);

        let requeue = app.next(Some(TaskKind::Requeue), 10).expect("requeue");
        assert!(requeue.tasks.is_empty());
    }

    #[test]
    fn next_reports_malformed_payloads_and_target_mismatches() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        let mut malformed = Task::pending("route:GET /bad", TaskKind::Route, "GET /bad");
        malformed.payload_json = Some("{not json".to_owned());
        app.store_mut()
            .expect("store")
            .enqueue_task(&malformed)
            .expect("enqueue malformed");
        let err = app
            .next(Some(TaskKind::Route), 1)
            .expect_err("malformed payload");
        assert!(matches!(err, AppError::Payload(PayloadError::Json(_))));

        let (_route_dir, route_repo) = axum_repo();
        let mut route_app = App::init(&route_repo).expect("init route workspace");
        let mut mismatch = build_route_task(&route_input(Method::Post, "/api/runs"), &[])
            .expect("build route task");
        mismatch.target_key = "POST /other".to_owned();
        route_app
            .store_mut()
            .expect("store")
            .enqueue_task(&mismatch)
            .expect("enqueue mismatch");
        let err = route_app
            .next(Some(TaskKind::Route), 1)
            .expect_err("target mismatch");
        assert!(matches!(
            err,
            AppError::Payload(PayloadError::InvalidPayload { ref reason, .. })
                if reason.contains("target_key")
        ));

        let (_schema_dir, schema_repo) = axum_repo();
        let mut schema_app = App::init(&schema_repo).expect("init schema workspace");
        let mut schema_mismatch =
            build_schema_task(&schema_input("RunSummary", 120), &[]).expect("build schema task");
        schema_mismatch.target_key = "Other".to_owned();
        schema_app
            .store_mut()
            .expect("store")
            .enqueue_task(&schema_mismatch)
            .expect("enqueue schema mismatch");
        let err = schema_app
            .next(Some(TaskKind::Schema), 1)
            .expect_err("schema target mismatch");
        assert!(matches!(
            err,
            AppError::Payload(PayloadError::InvalidPayload { ref reason, .. })
                if reason.contains("target_key")
        ));
    }

    #[test]
    fn next_concurrent_apps_never_double_claim() {
        let (_dir, repo) = write_repo(&[
            ("Cargo.toml", AXUM_CARGO),
            ("src/server.rs", AXUM_MULTI_SOURCE),
        ]);
        let mut setup = App::init(&repo).expect("init workspace");
        setup.discover(&[]).expect("discover");
        let total_tasks = setup.store().expect("store").count_tasks().expect("count");
        assert_eq!(total_tasks, 3);

        let app_a = App::open(&repo).expect("open a");
        let app_b = App::open(&repo).expect("open b");
        let barrier = Arc::new(Barrier::new(2));
        let barrier_a = Arc::clone(&barrier);
        let barrier_b = Arc::clone(&barrier);
        let handle_a = thread::spawn(move || {
            let mut app = app_a;
            barrier_a.wait();
            app.next(None, 2)
                .expect("next a")
                .tasks
                .into_iter()
                .map(|task| task.task_id)
                .collect::<Vec<_>>()
        });
        let handle_b = thread::spawn(move || {
            let mut app = app_b;
            barrier_b.wait();
            app.next(None, 2)
                .expect("next b")
                .tasks
                .into_iter()
                .map(|task| task.task_id)
                .collect::<Vec<_>>()
        });
        let claimed_a = handle_a.join().expect("join a");
        let claimed_b = handle_b.join().expect("join b");
        let mut union: std::collections::HashSet<String> = claimed_a.iter().cloned().collect();
        for id in &claimed_b {
            assert!(union.insert(id.clone()), "task {id} was double-claimed");
        }
        assert_eq!(union.len(), total_tasks);
    }

    #[test]
    fn next_at_reclaims_stale_lease() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let first = app
            .next_at(Some(TaskKind::Schema), 1, 300, 1_000)
            .expect("claim");
        assert_eq!(first.tasks.len(), 1);
        let early = app
            .next_at(Some(TaskKind::Schema), 1, 300, 1_299)
            .expect("still leased");
        assert!(early.tasks.is_empty());
        let reclaimed = app
            .next_at(Some(TaskKind::Schema), 1, 300, 1_300)
            .expect("reclaim");
        assert_eq!(reclaimed.tasks.len(), 1);
        assert_eq!(reclaimed.tasks[0].task_id, first.tasks[0].task_id);
        assert_ne!(reclaimed.claim_id, first.claim_id);
    }

    #[test]
    fn next_none_claims_requeue_as_third_wave_with_evidence() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");

        let requeue = RequeuePayload {
            http_status: Some(418),
            response_json: Some("{\"error\":\"teapot\"}".to_owned()),
            hygiene_finding: Some("missing-operation-description".to_owned()),
            ..RequeuePayload::new(
                "requeue:POST /api/runs",
                "POST /api/runs",
                "unexpectedStatus",
            )
        };
        let mut task = Task::pending(
            "requeue:POST /api/runs",
            TaskKind::Requeue,
            "POST /api/runs",
        );
        task.discovery_source = Some("agent_registered".to_owned());
        task.payload_json = Some(
            TaskPayload::Requeue(requeue.clone())
                .to_json()
                .expect("json"),
        );
        app.store_mut()
            .expect("store")
            .enqueue_task(&task)
            .expect("enqueue requeue");

        let schema = app.next(None, 10).expect("schema wave");
        assert_eq!(schema.tasks.len(), 1);
        assert_eq!(schema.tasks[0].kind, TaskKind::Schema);
        let route = app.next(None, 10).expect("route wave");
        assert_eq!(route.tasks.len(), 1);
        assert_eq!(route.tasks[0].kind, TaskKind::Route);
        let requeue_batch = app.next(None, 10).expect("requeue wave");
        assert_eq!(requeue_batch.tasks.len(), 1);
        let claim = &requeue_batch.tasks[0];
        assert_eq!(claim.kind, TaskKind::Requeue);
        assert_eq!(claim.task_id, "requeue:POST /api/runs");
        assert_eq!(claim.requeue, Some(requeue));
        let evidence = claim.requeue.as_ref().expect("requeue evidence");
        assert_eq!(evidence.reason, "unexpectedStatus");
        assert_eq!(evidence.http_status, Some(418));
        assert_eq!(
            evidence.response_json.as_deref(),
            Some("{\"error\":\"teapot\"}")
        );
        assert_eq!(
            evidence.hygiene_finding.as_deref(),
            Some("missing-operation-description")
        );
        assert_eq!(
            claim.discovery_source,
            Some(DiscoverySource::AgentRegistered)
        );
        assert_eq!(requeue_batch.remaining_counts.total, 0);

        let json = claim.to_json().expect("claim json");
        assert!(json.contains("\"http_status\":418"));
        assert!(json.contains("missing-operation-description"));

        let route_json = route.tasks[0].to_json().expect("route claim json");
        assert!(!route_json.contains("\"requeue\""));
    }

    #[test]
    fn next_releases_claim_on_malformed_payload_for_immediate_recovery() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");

        let valid = build_route_task(&route_input(Method::Post, "/api/runs"), &[])
            .expect("build valid route task");
        app.store_mut()
            .expect("store")
            .enqueue_task(&valid)
            .expect("enqueue valid");
        let mut malformed = Task::pending("route:GET /bad", TaskKind::Route, "GET /bad");
        malformed.payload_json = Some("{not json".to_owned());
        app.store_mut()
            .expect("store")
            .enqueue_task(&malformed)
            .expect("enqueue malformed");

        let err = app
            .next(Some(TaskKind::Route), 2)
            .expect_err("malformed payload poisons batch");
        assert!(matches!(err, AppError::Payload(PayloadError::Json(_))));

        for task_id in ["route:POST /api/runs", "route:GET /bad"] {
            let task = app
                .store()
                .expect("store")
                .get_task(task_id)
                .expect("get task")
                .expect("task row");
            assert_eq!(task.status, TaskStatus::Pending, "task {task_id}");
            assert_eq!(task.claim_id, None, "task {task_id}");
            assert_eq!(task.claimed_at, None, "task {task_id}");
        }

        let recovered = app
            .next(Some(TaskKind::Route), 1)
            .expect("valid task recoverable immediately");
        assert_eq!(recovered.tasks.len(), 1);
        assert_eq!(recovered.tasks[0].task_id, "route:POST /api/runs");
    }

    #[test]
    fn init_leaves_git_commit_empty_for_non_git_repo() {
        let (_dir, repo) = axum_repo();
        let app = App::init(&repo).expect("init workspace");
        let meta = app
            .store()
            .expect("store")
            .get_meta()
            .expect("meta")
            .expect("meta row");
        assert_eq!(meta.git_commit, "");
    }

    #[test]
    fn unopened_workspace_is_rejected_before_adapter_discovery() {
        let (_dir, repo) = axum_repo();
        let mut app = App::new(&repo);
        let err = app.discover(&[]).expect_err("workspace not open");
        assert!(matches!(err, AppError::WorkspaceNotOpen { .. }));
        let err = app.next(None, 1).expect_err("workspace not open");
        assert!(matches!(err, AppError::WorkspaceNotOpen { .. }));
    }
    const T43_AXUM_SOURCE: &str = r#"use axum::{Router, routing::get, Json};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
    pub seed: u64,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(get_runs))
}

async fn get_runs() -> Json<RunSummary> {
    let summary = RunSummary { id: "run".to_owned(), seed: 7 };
    let ok = true;
    match summary.id.as_str() {
        "X-Request-Id": {}
        _ => {}
    }
    let limit = 10u64;
    let tags = vec!["a"];
    let value = 1u64;
    let created: u16 = 201;
    Json(summary)
}

fn require_write_gate() -> bool {
    true
}

// .route("/api/runs", get(get_runs))
// pub seed: u64,
"#;

    const T43_PYTHON_SOURCE: &str = r#"from typing import TypedDict

from homeassistant.components.http import HomeAssistantView


class RunSummary(TypedDict):
    id: str


class ApiStatusView(HomeAssistantView):
    url = "/api/status"
    name = "api:status"
    requires_auth = True

    async def get(self, request):
        # return self.json({"message": "ok"})
        return self.json({"message": "ok"})
"#;

    const T43_UNSUPPORTED_SOURCE: &str = r#"pub fn register() {
    let router = make();
    router.route("/api/runs", get(get_runs));
    let summary = 1;
    let response = Json(summary);
}
"#;

    fn cite_in_source(source: &str, file: &str, needle: &str) -> Citation {
        let matches: Vec<(usize, &str)> = source
            .lines()
            .enumerate()
            .filter(|(_, line)| line.contains(needle))
            .map(|(index, line)| (index + 1, line))
            .collect();
        assert_eq!(
            matches.len(),
            1,
            "expected one fixture line containing {needle:?} in {file}, got {matches:?}"
        );
        let (line, snippet) = matches[0];
        Citation {
            file: file.to_owned(),
            start_line: line as u32,
            end_line: line as u32,
            snippet: snippet.to_owned(),
        }
    }

    fn cite_t43(file: &str, needle: &str) -> Citation {
        cite_in_source(T43_AXUM_SOURCE, file, needle)
    }

    fn cite_t43_python(file: &str, needle: &str) -> Citation {
        cite_in_source(T43_PYTHON_SOURCE, file, needle)
    }

    fn t43_axum_repo() -> (tempfile::TempDir, PathBuf) {
        write_repo(&[
            ("Cargo.toml", AXUM_CARGO),
            ("src/server.rs", T43_AXUM_SOURCE),
        ])
    }

    fn t43_schema_fragment() -> SchemaFragment {
        SchemaFragment {
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: cite_t43("src/server.rs", "pub struct RunSummary {"),
            description: Some("Summary metadata for a simulation run.".to_owned()),
            properties: BTreeMap::from([
                (
                    "id".to_owned(),
                    PropertyDraft {
                        schema_type: SchemaType::String,
                        required: true,
                        citation: cite_t43("src/server.rs", "pub id: String,"),
                        description: Some("Run identifier.".to_owned()),
                        properties: BTreeMap::new(),
                        items: None,
                    },
                ),
                (
                    "seed".to_owned(),
                    PropertyDraft {
                        schema_type: SchemaType::Integer,
                        required: true,
                        citation: cite_t43("src/server.rs", "    pub seed: u64,"),
                        description: None,
                        properties: BTreeMap::new(),
                        items: None,
                    },
                ),
            ]),
        }
    }

    fn t43_response(status: &str, citation: Citation) -> (String, ResponseDraft) {
        (
            status.to_owned(),
            ResponseDraft {
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation,
                description: None,
            },
        )
    }

    fn t43_minimal_route(
        operation_citation: Citation,
        response_citation: Citation,
    ) -> RouteFragment {
        RouteFragment {
            task_id: "route:GET /api/runs".to_owned(),
            method: Method::Get,
            path: "/api/runs".to_owned(),
            transport: Transport::Http,
            operation_citation,
            handler_citation: cite_t43("src/server.rs", "async fn get_runs()"),
            summary: None,
            description: None,
            security: None,
            parameters: Vec::new(),
            request_body: None,
            responses: BTreeMap::from([t43_response("200", response_citation)]),
        }
    }

    fn t43_full_route() -> RouteFragment {
        let mut headers = BTreeMap::new();
        headers.insert(
            "X-Request-Id".to_owned(),
            PropertyDraft {
                schema_type: SchemaType::String,
                required: false,
                citation: cite_t43("src/server.rs", "\"X-Request-Id\": {}"),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
        let mut responses = BTreeMap::new();
        responses.insert(
            "200".to_owned(),
            ResponseDraft {
                content_type: Some("application/json".to_owned()),
                schema_ref: Some("RunSummary".to_owned()),
                properties: BTreeMap::new(),
                headers,
                citation: cite_t43("src/server.rs", "Json(summary)"),
                description: Some("Run list.".to_owned()),
            },
        );
        RouteFragment {
            task_id: "route:GET /api/runs".to_owned(),
            method: Method::Get,
            path: "/api/runs".to_owned(),
            transport: Transport::Http,
            operation_citation: cite_t43("src/server.rs", "        .route(\"/api/runs\""),
            handler_citation: cite_t43("src/server.rs", "async fn get_runs()"),
            summary: Some("List runs.".to_owned()),
            description: Some("Returns all runs.".to_owned()),
            security: Some(SecurityDraft {
                scheme: "bearer".to_owned(),
                name: "operatorPasscode".to_owned(),
                header_name: None,
                citation: cite_t43("src/server.rs", "fn require_write_gate()"),
            }),
            parameters: vec![ParameterDraft {
                name: "limit".to_owned(),
                location: ParameterLocation::Query,
                required: false,
                schema_type: SchemaType::Integer,
                citation: cite_t43("src/server.rs", "let limit = 10u64;"),
                description: Some("Page size.".to_owned()),
            }],
            request_body: Some(RequestBodyDraft {
                content_type: "application/json".to_owned(),
                schema_ref: Some("RunSummary".to_owned()),
                properties: BTreeMap::new(),
                citation: cite_t43("src/server.rs", "async fn get_runs() -> Json<RunSummary> {"),
                description: Some("Run request.".to_owned()),
            }),
            responses,
        }
    }

    fn assert_conservation(result: &SubmitResult) {
        assert_eq!(
            result.proposed,
            result.kept + result.dropped,
            "proposed == kept + dropped for {result:?}"
        );
        assert_eq!(result.kept, result.kept_elements.len());
        assert_eq!(result.dropped, result.drops.len());
    }

    fn submit_t43_schema_and_route(app: &mut App) -> (SubmitResult, SubmitResult) {
        let schema_batch = app
            .next(Some(TaskKind::Schema), 10)
            .expect("claim schema task");
        assert_eq!(schema_batch.tasks.len(), 1);
        let schema_fragment = DraftFragment::Schema(t43_schema_fragment());
        let schema_result = app
            .submit_fragment(&schema_batch.claim_id, &schema_fragment)
            .expect("submit schema");

        let route_batch = app
            .next(Some(TaskKind::Route), 10)
            .expect("claim route task");
        assert_eq!(route_batch.tasks.len(), 1);
        let route_fragment = DraftFragment::Route(Box::new(t43_full_route()));
        let route_result = app
            .submit_fragment(&route_batch.claim_id, &route_fragment)
            .expect("submit route");
        (schema_result, route_result)
    }

    #[test]
    fn submit_and_assemble_axum_end_to_end_with_yaml_and_sidecar() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        let summary = app.discover(&[]).expect("discover");
        assert_eq!(summary.adapters_used, vec!["rust-axum".to_owned()]);
        assert_eq!(summary.schemas_enqueued, 1);
        assert_eq!(summary.routes_enqueued, 1);

        // Schema submission through the JSON-string API accepts the blueprint
        // payload and keeps every element (structural + inferred descriptions).
        let schema_batch = app
            .next(Some(TaskKind::Schema), 10)
            .expect("claim schema task");
        assert_eq!(schema_batch.tasks[0].task_id, "schema:RunSummary");
        let schema_fragment = DraftFragment::Schema(t43_schema_fragment());
        let schema_json = serde_json::to_string(&schema_fragment).expect("serialize schema");
        let schema_result = app
            .submit(&schema_batch.claim_id, &schema_json)
            .expect("submit schema json");
        assert_eq!(schema_result.task_id, "schema:RunSummary");
        assert_eq!(schema_result.claim_id, schema_batch.claim_id);
        assert_eq!(schema_result.proposed, 5);
        assert_eq!(schema_result.kept, 5);
        assert_eq!(schema_result.dropped, 0);
        assert!(schema_result.drops.is_empty());
        assert_conservation(&schema_result);
        let schema_kept = schema_result
            .kept_elements
            .iter()
            .map(|element| (element.pointer.as_str(), element.evidence.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            schema_kept,
            vec![
                ("/components/schemas/RunSummary", "static"),
                ("/components/schemas/RunSummary/properties/id", "static"),
                ("/components/schemas/RunSummary/properties/seed", "static"),
                ("/components/schemas/RunSummary/description", "inferred"),
                (
                    "/components/schemas/RunSummary/properties/id/description",
                    "inferred"
                ),
            ]
        );

        let stored_schema = app
            .store()
            .expect("store")
            .get_verified_fragment("schema:RunSummary")
            .expect("get verified schema")
            .expect("schema row");
        assert_eq!(stored_schema.kind, "schema");
        assert_eq!(stored_schema.target_key, "RunSummary");
        assert_eq!(stored_schema.kept_element_count, 5);
        let stored_schema_json: serde_json::Value =
            serde_json::from_str(&stored_schema.evidence_json).expect("evidence json");
        assert_eq!(stored_schema_json["kept"].as_array().map(Vec::len), Some(5));

        // Route submission references the verified schema and carries every
        // route element kind with canonical pointers.
        let route_batch = app
            .next(Some(TaskKind::Route), 10)
            .expect("claim route task");
        assert_eq!(route_batch.tasks.len(), 1);
        let claim = &route_batch.tasks[0];
        assert_eq!(claim.task_id, "route:GET /api/runs");
        assert!(
            claim
                .schema_index
                .iter()
                .any(|entry| entry.name == "RunSummary"),
            "fresh schema index should include verified RunSummary"
        );
        let route_result = app
            .submit_fragment(
                &route_batch.claim_id,
                &DraftFragment::Route(Box::new(t43_full_route())),
            )
            .expect("submit route");
        assert_eq!(route_result.task_id, "route:GET /api/runs");
        assert_eq!(route_result.proposed, 11);
        assert_eq!(route_result.kept, 11);
        assert_eq!(route_result.dropped, 0);
        assert_conservation(&route_result);
        let route_pointers = route_result
            .kept_elements
            .iter()
            .map(|element| element.pointer.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            route_pointers,
            vec![
                "/paths/GET ~1api~1runs",
                "/paths/GET ~1api~1runs/parameters/0",
                "/paths/GET ~1api~1runs/requestBody",
                "/paths/GET ~1api~1runs/responses/200",
                "/paths/GET ~1api~1runs/responses/200/headers/X-Request-Id",
                "/paths/GET ~1api~1runs/security",
                "/paths/GET ~1api~1runs/summary",
                "/paths/GET ~1api~1runs/description",
                "/paths/GET ~1api~1runs/parameters/0/description",
                "/paths/GET ~1api~1runs/requestBody/description",
                "/paths/GET ~1api~1runs/responses/200/description",
            ]
        );
        let evidence_for = |pointer: &str| {
            route_result
                .kept_elements
                .iter()
                .find(|element| element.pointer == pointer)
                .map(|element| element.evidence.as_str())
                .expect("kept pointer")
        };
        assert_eq!(evidence_for("/paths/GET ~1api~1runs"), "cited");
        assert_eq!(evidence_for("/paths/GET ~1api~1runs/summary"), "inferred");
        assert_eq!(
            evidence_for("/paths/GET ~1api~1runs/responses/200"),
            "cited"
        );

        let assembled = app.assemble(false).expect("assemble");
        assert_eq!(assembled.paths, 1);
        assert_eq!(assembled.routes, 1);
        assert_eq!(assembled.schemas, 1);
        assert_eq!(assembled.counts.paths, 1);
        assert_eq!(assembled.counts.operations, 1);
        assert_eq!(assembled.counts.schemas, 1);
        assert!(assembled.counts.evidence_elements >= 15);
        assert_eq!(assembled.openapi_path, repo.join("openapi.yaml"));
        assert_eq!(assembled.evidence_path, repo.join("evidence.json"));
        assert_eq!(
            fs::read_to_string(repo.join("openapi.yaml")).expect("read yaml"),
            assembled.yaml
        );
        assert_eq!(
            fs::read_to_string(repo.join("evidence.json")).expect("read sidecar"),
            assembled.evidence_json
        );

        assert!(assembled.yaml.contains("openapi: \"3.1.0\""));
        assert!(assembled.yaml.contains("\"/api/runs\":"));
        assert!(assembled.yaml.contains("summary: \"List runs.\""));
        assert!(
            assembled
                .yaml
                .contains("description: \"Returns all runs.\"")
        );
        assert!(
            assembled
                .yaml
                .contains("      security:\n        - operatorPasscode: []")
        );
        assert!(assembled.yaml.contains("X-Request-Id:"));
        assert!(
            assembled
                .yaml
                .contains("$ref: \"#/components/schemas/RunSummary\"")
        );
        assert!(
            assembled
                .yaml
                .contains("operatorPasscode:\n      type: \"http\"\n      scheme: \"bearer\"")
        );
        assert!(
            assembled
                .yaml
                .contains("RunSummary:\n      type: \"object\"\n      description: \"Summary metadata for a simulation run.\"")
        );

        let sidecar: serde_json::Value =
            serde_json::from_str(&assembled.evidence_json).expect("sidecar json");
        assert_eq!(sidecar["openapi"], "3.1.0");
        let elements = sidecar["elements"].as_object().expect("elements object");
        assert_eq!(
            elements["/components/schemas/RunSummary"]["evidence"],
            "static"
        );
        assert_eq!(
            elements["/components/schemas/RunSummary/properties/id"]["evidence"],
            "static"
        );
        assert_eq!(
            elements["/components/schemas/RunSummary/description"]["evidence"],
            "inferred"
        );
        assert_eq!(elements["/paths/GET ~1api~1runs"]["evidence"], "cited");
        assert_eq!(
            elements["/paths/GET ~1api~1runs/summary"]["evidence"],
            "inferred"
        );
        assert_eq!(
            elements["/paths/GET ~1api~1runs/responses/200/headers/X-Request-Id"]["evidence"],
            "cited"
        );
        assert_eq!(
            elements["/components/securitySchemes/operatorPasscode"]["evidence"],
            "cited"
        );
        assert_eq!(
            elements["/paths/GET ~1api~1runs"]["citation"]["file"],
            "src/server.rs"
        );
    }

    const RENAME_ALL_AXUM_SOURCE: &str = r#"use axum::{Router, routing::get, Json};
use serde::Serialize;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub run_id: String,
    pub seed: u64,
}

pub fn build() -> Router {
    Router::new().route("/api/runs", get(get_runs))
}

async fn get_runs() -> Json<RunSummary> {
    Json(RunSummary { run_id: "run".to_owned(), seed: 7 })
}
"#;

    fn rename_all_axum_repo() -> (tempfile::TempDir, PathBuf) {
        write_repo(&[
            ("Cargo.toml", AXUM_CARGO),
            ("src/server.rs", RENAME_ALL_AXUM_SOURCE),
        ])
    }

    fn force_llm_draft_and_claim_schema(app: &mut App, task_id: &str) -> ClaimPayload {
        let task = app
            .store()
            .expect("store")
            .get_task(task_id)
            .expect("get task")
            .expect("task row");
        let mut payload =
            TaskPayload::from_json(task.payload_json.as_deref().expect("payload_json"))
                .expect("parse task payload");
        let TaskPayload::Schema(schema_payload) = &mut payload else {
            panic!("expected schema task payload");
        };
        schema_payload.source_kind = SourceKind::LlmDraft;
        let mut updated = task;
        updated.payload_json = Some(payload.to_json().expect("serialize payload"));
        app.store_mut()
            .expect("store")
            .enqueue_task(&updated)
            .expect("update task payload");
        let batch = app.next(Some(TaskKind::Schema), 10).expect("claim schema");
        batch
            .tasks
            .into_iter()
            .find(|claim| claim.task_id == task_id)
            .expect("claimed schema task")
    }

    #[test]
    fn rename_all_schema_property_is_anchored_on_rust_field_and_kept_end_to_end() {
        let (_dir, repo) = rename_all_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        let summary = app.discover(&[]).expect("discover");
        assert_eq!(summary.adapters_used, vec!["rust-axum".to_owned()]);

        // Force the claimed schema task to `llm_draft` so the citation gate
        // runs rule 5 instead of the deterministic-static exemption.
        let claim = force_llm_draft_and_claim_schema(&mut app, "schema:RunSummary");
        assert_eq!(claim.source_kind, Some(SourceKind::LlmDraft));
        let metadata = &claim.source_spans.property_metadata["runId"];
        assert_eq!(metadata.rust_name, "run_id");
        assert_eq!(metadata.wire_name, "runId");
        assert_eq!(metadata.schema_type, SchemaType::String);
        assert!(metadata.required);

        let declaration = cite_in_source(
            RENAME_ALL_AXUM_SOURCE,
            "src/server.rs",
            "pub struct RunSummary {",
        );
        // The property key is the WIRE name (`runId`), but its citation is
        // the Rust field declaration line (`pub run_id: String,`).
        let run_id = cite_in_source(
            RENAME_ALL_AXUM_SOURCE,
            "src/server.rs",
            "    pub run_id: String,",
        );
        let fragment = DraftFragment::Schema(SchemaFragment {
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: SourceKind::LlmDraft,
            citation: declaration,
            description: None,
            properties: BTreeMap::from([(
                "runId".to_owned(),
                PropertyDraft {
                    schema_type: SchemaType::String,
                    required: true,
                    citation: run_id,
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                },
            )]),
        });
        let result = app
            .submit_fragment(&claim.claim_id, &fragment)
            .expect("submit rename_all schema");
        assert_eq!(result.proposed, 2);
        assert_eq!(result.kept, 2);
        assert_eq!(result.dropped, 0);
        assert!(result.drops.is_empty());
        assert_conservation(&result);
        let kept_property = result
            .kept_elements
            .iter()
            .find(|element| element.pointer == "/components/schemas/RunSummary/properties/runId")
            .expect("wire-named property kept");
        assert_eq!(kept_property.evidence, "cited");

        let assembled = app.assemble(false).expect("assemble rename_all schema");
        assert!(assembled.yaml.contains("runId:"), "{}", assembled.yaml);
        assert!(
            !assembled.yaml.contains("run_id:"),
            "emitted OpenAPI property must keep the wire name: {}",
            assembled.yaml
        );
    }

    #[test]
    fn rename_all_schema_property_still_drops_when_cited_identifier_is_wrong() {
        let (_dir, repo) = rename_all_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let claim = force_llm_draft_and_claim_schema(&mut app, "schema:RunSummary");

        let declaration = cite_in_source(
            RENAME_ALL_AXUM_SOURCE,
            "src/server.rs",
            "pub struct RunSummary {",
        );
        // Citing the `seed` field line does not contain the Rust field
        // identifier `run_id` the wire name `runId` anchors on.
        let wrong = cite_in_source(
            RENAME_ALL_AXUM_SOURCE,
            "src/server.rs",
            "    pub seed: u64,",
        );
        let fragment = DraftFragment::Schema(SchemaFragment {
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: SourceKind::LlmDraft,
            citation: declaration,
            description: None,
            properties: BTreeMap::from([(
                "runId".to_owned(),
                PropertyDraft {
                    schema_type: SchemaType::String,
                    required: true,
                    citation: wrong,
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                },
            )]),
        });
        let result = app
            .submit_fragment(&claim.claim_id, &fragment)
            .expect("submit with wrong identifier");
        assert_eq!(result.kept, 1, "declaration stays kept");
        assert_eq!(result.dropped, 1);
        let drop_row = result
            .drops
            .iter()
            .find(|drop| drop.pointer == "/components/schemas/RunSummary/properties/runId")
            .expect("property drop record");
        assert_eq!(drop_row.drop_reason, "anchorMismatch");
        assert_eq!(result.task_status, "claimed");
    }

    #[test]
    fn submit_python_ha_route_uses_python_language_and_anchor_rules() {
        let (_dir, repo) =
            write_repo(&[("homeassistant/components/api/views.py", T43_PYTHON_SOURCE)]);
        let mut app = App::init(&repo).expect("init workspace");
        let summary = app.discover(&[]).expect("discover");
        assert_eq!(summary.adapters_used, vec!["python-ha".to_owned()]);

        let schema_batch = app.next(Some(TaskKind::Schema), 10).expect("claim schema");
        assert_eq!(schema_batch.tasks.len(), 1);
        let schema_claim = &schema_batch.tasks[0];
        let declaration = schema_claim
            .source_spans
            .declaration_span
            .clone()
            .expect("declaration span");
        let id_span = schema_claim
            .source_spans
            .property_spans
            .get("id")
            .cloned()
            .expect("id property span");
        let schema_fragment = DraftFragment::Schema(SchemaFragment {
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: schema_claim
                .source_kind
                .unwrap_or(SourceKind::DeterministicStatic),
            citation: declaration,
            description: None,
            properties: BTreeMap::from([(
                "id".to_owned(),
                PropertyDraft {
                    schema_type: SchemaType::String,
                    required: true,
                    citation: id_span,
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                },
            )]),
        });
        let schema_result = app
            .submit_fragment(&schema_batch.claim_id, &schema_fragment)
            .expect("submit python schema");
        assert_eq!(schema_result.dropped, 0);
        assert_conservation(&schema_result);

        let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
        assert_eq!(route_batch.tasks.len(), 1);
        let route_claim = &route_batch.tasks[0];
        assert_eq!(route_claim.task_id, "route:GET /api/status");
        let operation_citation = route_claim
            .source_spans
            .route_span
            .clone()
            .expect("route span");
        let handler_citation = route_claim
            .source_spans
            .handler_span
            .clone()
            .unwrap_or_else(|| operation_citation.clone());
        let route_fragment = RouteFragment {
            task_id: "route:GET /api/status".to_owned(),
            method: Method::Get,
            path: "/api/status".to_owned(),
            transport: Transport::Http,
            operation_citation,
            handler_citation,
            summary: Some("API status.".to_owned()),
            description: None,
            security: Some(SecurityDraft {
                scheme: "bearer".to_owned(),
                name: "operatorPasscode".to_owned(),
                header_name: None,
                citation: cite_t43_python(
                    "homeassistant/components/api/views.py",
                    "requires_auth = True",
                ),
            }),
            parameters: Vec::new(),
            request_body: None,
            responses: BTreeMap::from([(
                "200".to_owned(),
                ResponseDraft {
                    content_type: Some("application/json".to_owned()),
                    schema_ref: None,
                    properties: BTreeMap::new(),
                    headers: BTreeMap::new(),
                    citation: cite_t43_python(
                        "homeassistant/components/api/views.py",
                        "        return self.json(",
                    ),
                    description: None,
                },
            )]),
        };
        let route_result = app
            .submit_fragment(
                &route_batch.claim_id,
                &DraftFragment::Route(Box::new(route_fragment)),
            )
            .expect("submit python route");
        assert_eq!(route_result.dropped, 0);
        assert_eq!(route_result.kept, 4);
        assert_conservation(&route_result);
        // The implicit-200 `self.json(` marker comes from the detected
        // python-ha adapter, not from a Rust table.
        let response = route_result
            .kept_elements
            .iter()
            .find(|element| element.pointer.ends_with("/responses/200"))
            .expect("kept python response");
        assert_eq!(response.evidence, "cited");
        assert_eq!(response.element_kind, "statusCode");

        let assembled = app.assemble(false).expect("assemble python route");
        assert!(assembled.yaml.contains("\"/api/status\":"));
        assert!(assembled.yaml.contains("summary: \"API status.\""));
        assert!(assembled.yaml.contains("operatorPasscode:"));
        let sidecar: serde_json::Value =
            serde_json::from_str(&assembled.evidence_json).expect("sidecar json");
        assert_eq!(
            sidecar["elements"]["/paths/GET ~1api~1status/responses/200"]["citation"]["file"],
            "homeassistant/components/api/views.py"
        );
    }

    #[test]
    fn submit_route_inline_pointer_coverage_keeps_nested_fields_and_items() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
        assert_eq!(route_batch.tasks.len(), 1);

        let mut response_properties = BTreeMap::new();
        response_properties.insert(
            "ok".to_owned(),
            PropertyDraft {
                schema_type: SchemaType::Boolean,
                required: true,
                citation: cite_t43("src/server.rs", "let ok = true;"),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
        response_properties.insert(
            "tags".to_owned(),
            PropertyDraft {
                schema_type: SchemaType::Array,
                required: false,
                citation: cite_t43("src/server.rs", "let tags = vec![\"a\"];"),
                description: None,
                properties: BTreeMap::new(),
                items: Some(Box::new(PropertyDraft {
                    schema_type: SchemaType::String,
                    required: false,
                    citation: cite_t43("src/server.rs", "let tags = vec![\"a\"];"),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                })),
            },
        );
        let mut nested = BTreeMap::new();
        nested.insert(
            "value".to_owned(),
            PropertyDraft {
                schema_type: SchemaType::Integer,
                required: true,
                citation: cite_t43("src/server.rs", "let value = 1u64;"),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
        response_properties.insert(
            "summary".to_owned(),
            PropertyDraft {
                schema_type: SchemaType::Object,
                required: false,
                citation: cite_t43("src/server.rs", "let summary = RunSummary"),
                description: None,
                properties: nested.clone(),
                items: None,
            },
        );

        let mut headers = BTreeMap::new();
        headers.insert(
            "X-Request-Id".to_owned(),
            PropertyDraft {
                schema_type: SchemaType::Object,
                required: false,
                citation: cite_t43("src/server.rs", "\"X-Request-Id\": {}"),
                description: None,
                properties: BTreeMap::from([(
                    "value".to_owned(),
                    PropertyDraft {
                        schema_type: SchemaType::Integer,
                        required: true,
                        citation: cite_t43("src/server.rs", "let value = 1u64;"),
                        description: None,
                        properties: BTreeMap::new(),
                        items: None,
                    },
                )]),
                items: None,
            },
        );
        let mut request_properties = BTreeMap::new();
        request_properties.insert(
            "seed".to_owned(),
            PropertyDraft {
                schema_type: SchemaType::Integer,
                required: true,
                citation: cite_t43("src/server.rs", "    pub seed: u64,"),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
        let route = RouteFragment {
            task_id: "route:GET /api/runs".to_owned(),
            method: Method::Get,
            path: "/api/runs".to_owned(),
            transport: Transport::Http,
            operation_citation: cite_t43("src/server.rs", "        .route(\"/api/runs\""),
            handler_citation: cite_t43("src/server.rs", "async fn get_runs()"),
            summary: None,
            description: None,
            security: None,
            parameters: Vec::new(),
            request_body: Some(RequestBodyDraft {
                content_type: "application/json".to_owned(),
                schema_ref: None,
                properties: request_properties,
                citation: cite_t43("src/server.rs", "let ok = true;"),
                description: None,
            }),
            responses: BTreeMap::from([(
                "200".to_owned(),
                ResponseDraft {
                    content_type: Some("application/json".to_owned()),
                    schema_ref: None,
                    properties: response_properties,
                    headers,
                    citation: cite_t43("src/server.rs", "Json(summary)"),
                    description: None,
                },
            )]),
        };
        let result = app
            .submit_fragment(
                &route_batch.claim_id,
                &DraftFragment::Route(Box::new(route)),
            )
            .expect("submit inline route");
        assert_eq!(result.dropped, 0);
        assert_conservation(&result);
        let pointers = result
            .kept_elements
            .iter()
            .map(|element| element.pointer.as_str())
            .collect::<Vec<_>>();
        let base = "/paths/GET ~1api~1runs";
        assert_eq!(
            pointers,
            [
                base.to_owned(),
                format!("{base}/requestBody"),
                format!("{base}/requestBody/properties/seed"),
                format!("{base}/responses/200"),
                format!("{base}/responses/200/headers/X-Request-Id"),
                format!("{base}/responses/200/headers/X-Request-Id/properties/value"),
                format!("{base}/responses/200/properties/ok"),
                format!("{base}/responses/200/properties/summary"),
                format!("{base}/responses/200/properties/summary/properties/value"),
                format!("{base}/responses/200/properties/tags"),
                format!("{base}/responses/200/properties/tags/items"),
            ]
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
        );
        let kinds = result
            .kept_elements
            .iter()
            .map(|element| element.element_kind.as_str())
            .collect::<Vec<_>>();
        assert!(kinds.contains(&"requestField"));
        assert!(kinds.contains(&"responseField"));
        assert!(kinds.contains(&"header"));
        assert!(kinds.contains(&"statusCode"));
    }

    #[test]
    fn submit_drops_wrong_snippet_and_logs_exact_drop_reason() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
        let mut response_citation = cite_t43("src/server.rs", "Json(summary)");
        response_citation.snippet = "    not the real line".to_owned();
        let route = t43_minimal_route(
            cite_t43("src/server.rs", "        .route(\"/api/runs\""),
            response_citation,
        );
        let result = app
            .submit_fragment(
                &route_batch.claim_id,
                &DraftFragment::Route(Box::new(route)),
            )
            .expect("submit route with bad snippet");
        assert_eq!(result.proposed, 2);
        assert_eq!(result.kept, 1);
        assert_eq!(result.dropped, 1);
        assert_conservation(&result);
        assert_eq!(result.drops.len(), 1);
        assert_eq!(
            result.drops[0].pointer,
            "/paths/GET ~1api~1runs/responses/200"
        );
        assert_eq!(result.drops[0].element_kind, "statusCode");
        assert_eq!(result.drops[0].drop_reason, "snippetMismatch");
        assert!(result.drops[0].citation.is_some());

        let stored_drops = app
            .store()
            .expect("store")
            .list_drops_for_task("route:GET /api/runs")
            .expect("list drops");
        assert_eq!(stored_drops.len(), 1);
        assert_eq!(stored_drops[0].drop_reason, "snippetMismatch");
        assert_eq!(
            stored_drops[0].pointer,
            "/paths/GET ~1api~1runs/responses/200"
        );
        let row = app
            .store()
            .expect("store")
            .get_verified_fragment("route:GET /api/runs")
            .expect("get fragment")
            .expect("fragment row");
        assert_eq!(row.kept_element_count, 1);
    }

    #[test]
    fn submit_drop_heavy_task_stays_claimed_for_same_claim_resubmit() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");

        // First submission drops one element: the partial fragment + drop are
        // stored, but the lease is NOT completed.
        let mut response_citation = cite_t43("src/server.rs", "Json(summary)");
        response_citation.snippet = "    not the real line".to_owned();
        let bad = t43_minimal_route(
            cite_t43("src/server.rs", "        .route(\"/api/runs\""),
            response_citation,
        );
        let partial = app
            .submit_fragment(&route_batch.claim_id, &DraftFragment::Route(Box::new(bad)))
            .expect("drop-heavy submit");
        assert_eq!(partial.dropped, 1);
        assert_eq!(partial.task_status, "claimed");
        {
            let store = app.store().expect("store");
            // Evidence is not lost: the partial fragment row and drop row are
            // stored even though the task stays claimed.
            assert!(
                store
                    .get_verified_fragment("route:GET /api/runs")
                    .expect("get fragment")
                    .is_some()
            );
            assert_eq!(store.count_drops().expect("drops"), 1);
            let task = store
                .get_task("route:GET /api/runs")
                .expect("get task")
                .expect("task row");
            assert_eq!(task.status, TaskStatus::Claimed);
            assert_eq!(
                task.claim_id.as_deref(),
                Some(route_batch.claim_id.as_str())
            );
        }

        // The retry loop the MCP prompt/skill describe: resubmit the
        // corrected fragment for the same claimed task with the SAME
        // claim_id — no re-claim needed, no TaskNotClaimed.
        let corrected = t43_minimal_route(
            cite_t43("src/server.rs", "        .route(\"/api/runs\""),
            cite_t43("src/server.rs", "Json(summary)"),
        );
        let done = app
            .submit_fragment(
                &route_batch.claim_id,
                &DraftFragment::Route(Box::new(corrected)),
            )
            .expect("corrected resubmit under the same claim");
        assert_eq!(done.dropped, 0);
        assert_eq!(done.kept, 2);
        assert_eq!(done.task_status, "done");
        let task = app
            .store()
            .expect("store")
            .get_task("route:GET /api/runs")
            .expect("get task")
            .expect("task row");
        assert_eq!(task.status, TaskStatus::Done);
        assert_eq!(task.claim_id, None);
        // The drop audit trail survives the corrected resubmit.
        assert_eq!(app.store().expect("store").count_drops().expect("drops"), 1);
    }

    #[test]
    fn submit_drop_heavy_task_is_recovered_by_stale_lease_reclaim() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
        let mut response_citation = cite_t43("src/server.rs", "Json(summary)");
        response_citation.snippet = "    not the real line".to_owned();
        let bad = t43_minimal_route(
            cite_t43("src/server.rs", "        .route(\"/api/runs\""),
            response_citation,
        );
        let partial = app
            .submit_fragment(&route_batch.claim_id, &DraftFragment::Route(Box::new(bad)))
            .expect("drop-heavy submit");
        assert_eq!(partial.task_status, "claimed");

        // Simulate the agent dying mid-retry: the lease ages out and the
        // ordinary stale-lease reclaim resets the drop-heavy task to pending
        // (a far-future clock makes the current claimed_at stale).
        let now = unix_now() + 10_000;
        let reclaimed = app
            .store_mut()
            .expect("store")
            .reclaim_stale_claims_at(300, now)
            .expect("reclaim stale claims");
        assert_eq!(reclaimed, 1);
        {
            let task = app
                .store()
                .expect("store")
                .get_task("route:GET /api/runs")
                .expect("get task")
                .expect("task row");
            assert_eq!(task.status, TaskStatus::Pending);
            assert_eq!(task.claim_id, None);
        }

        // The next claimer leases the recovered task and completes it.
        let second_batch = app
            .next(Some(TaskKind::Route), 10)
            .expect("re-claim recovered task");
        assert_eq!(second_batch.tasks.len(), 1);
        assert_eq!(second_batch.tasks[0].task_id, "route:GET /api/runs");
        let done = app
            .submit_fragment(
                &second_batch.claim_id,
                &DraftFragment::Route(Box::new(t43_minimal_route(
                    cite_t43("src/server.rs", "        .route(\"/api/runs\""),
                    cite_t43("src/server.rs", "Json(summary)"),
                ))),
            )
            .expect("complete recovered task");
        assert_eq!(done.dropped, 0);
        assert_eq!(done.task_status, "done");
    }

    #[test]
    fn submit_drop_heavy_resubmit_with_wrong_claim_is_rejected() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
        let mut response_citation = cite_t43("src/server.rs", "Json(summary)");
        response_citation.snippet = "    not the real line".to_owned();
        let bad = t43_minimal_route(
            cite_t43("src/server.rs", "        .route(\"/api/runs\""),
            response_citation,
        );
        app.submit_fragment(&route_batch.claim_id, &DraftFragment::Route(Box::new(bad)))
            .expect("drop-heavy submit");
        let (fragments_before, drops_before) = {
            let store = app.store().expect("store");
            (
                store.count_verified_fragments().expect("fragments"),
                store.count_drops().expect("drops"),
            )
        };

        // A stale/wrong claim cannot stage even a partial fragment: the lease
        // check runs in the same transaction, so nothing persists.
        let corrected = t43_minimal_route(
            cite_t43("src/server.rs", "        .route(\"/api/runs\""),
            cite_t43("src/server.rs", "Json(summary)"),
        );
        let err = app
            .submit_fragment("wrong-claim", &DraftFragment::Route(Box::new(corrected)))
            .expect_err("wrong claim must not stage");
        assert!(matches!(
            err,
            AppError::TaskNotClaimed { ref status, .. } if status == "claimed"
        ));
        let store = app.store().expect("store");
        assert_eq!(
            store.count_verified_fragments().expect("fragments"),
            fragments_before
        );
        assert_eq!(store.count_drops().expect("drops"), drops_before);
    }

    #[test]
    fn submit_drops_comment_only_anchor_and_description_without_parent() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        let input = SchemaTaskInput::new(
            "RunSummary",
            SourceKind::LlmDraft,
            cite_t43("src/server.rs", "pub struct RunSummary {"),
        )
        .with_property_span("seed", cite_t43("src/server.rs", "// pub seed: u64,"));
        let task = build_schema_task(&input, &[]).expect("build llm schema task");
        app.store_mut()
            .expect("store")
            .enqueue_task(&task)
            .expect("enqueue schema task");
        let schema_batch = app.next(Some(TaskKind::Schema), 10).expect("claim schema");
        let schema = SchemaFragment {
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: SourceKind::LlmDraft,
            citation: cite_t43("src/server.rs", "pub struct RunSummary {"),
            description: None,
            properties: BTreeMap::from([(
                "seed".to_owned(),
                PropertyDraft {
                    schema_type: SchemaType::Integer,
                    required: true,
                    // A comment-only mention of `seed` must not anchor.
                    citation: cite_t43("src/server.rs", "// pub seed: u64,"),
                    description: Some("Stale inferred description.".to_owned()),
                    properties: BTreeMap::new(),
                    items: None,
                },
            )]),
        };
        let result = app
            .submit_fragment(&schema_batch.claim_id, &DraftFragment::Schema(schema))
            .expect("submit schema with comment-only anchor");
        assert_eq!(result.proposed, 3);
        assert_eq!(result.kept, 1);
        assert_eq!(result.dropped, 2);
        assert_conservation(&result);
        let reasons: Vec<(&str, &str)> = result
            .drops
            .iter()
            .map(|drop| (drop.pointer.as_str(), drop.drop_reason.as_str()))
            .collect();
        assert_eq!(
            reasons,
            vec![
                (
                    "/components/schemas/RunSummary/properties/seed",
                    "anchorMismatch"
                ),
                (
                    "/components/schemas/RunSummary/properties/seed/description",
                    "anchorMismatch"
                ),
            ]
        );
        assert_eq!(result.drops[0].element_kind, "requestField");
        assert_eq!(result.drops[1].element_kind, "description");
        assert_eq!(result.kept_elements[0].evidence, "cited");
    }

    #[test]
    fn submit_drops_non_200_implicit_ok_marker() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
        let mut route = t43_minimal_route(
            cite_t43("src/server.rs", "        .route(\"/api/runs\""),
            cite_t43("src/server.rs", "Json(summary)"),
        );
        // `Json(` is an implicit-200 marker only; status 201 needs an
        // explicit 201 literal or StatusCode::CREATED.
        route.responses = BTreeMap::from([t43_response(
            "201",
            cite_t43("src/server.rs", "Json(summary)"),
        )]);
        let result = app
            .submit_fragment(
                &route_batch.claim_id,
                &DraftFragment::Route(Box::new(route)),
            )
            .expect("submit route with non-200 marker");
        assert_eq!(result.proposed, 2);
        assert_eq!(result.kept, 1);
        assert_eq!(result.dropped, 1);
        assert_conservation(&result);
        assert_eq!(
            result.drops[0].pointer,
            "/paths/GET ~1api~1runs/responses/201"
        );
        assert_eq!(result.drops[0].element_kind, "statusCode");
        assert_eq!(result.drops[0].drop_reason, "anchorMismatch");

        // A line with an explicit 201 literal anchors the same response.
        let (_dir2, repo2) = t43_axum_repo();
        let mut app2 = App::init(&repo2).expect("init workspace");
        app2.discover(&[]).expect("discover");
        let route_batch2 = app2.next(Some(TaskKind::Route), 10).expect("claim route");
        let mut route2 = t43_minimal_route(
            cite_t43("src/server.rs", "        .route(\"/api/runs\""),
            cite_t43("src/server.rs", "Json(summary)"),
        );
        route2.responses = BTreeMap::from([t43_response(
            "201",
            cite_t43("src/server.rs", "let created: u16 = 201;"),
        )]);
        let result2 = app2
            .submit_fragment(
                &route_batch2.claim_id,
                &DraftFragment::Route(Box::new(route2)),
            )
            .expect("submit route with explicit 201");
        assert_eq!(result2.proposed, 2);
        assert_eq!(result2.kept, 2);
        assert_eq!(result2.dropped, 0);
        assert_conservation(&result2);
    }

    #[test]
    fn submit_drops_route_description_when_parent_operation_fails() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
        let mut bad_operation = cite_t43("src/server.rs", "        .route(\"/api/runs\"");
        bad_operation.snippet = "not the route line".to_owned();
        let mut route =
            t43_minimal_route(bad_operation, cite_t43("src/server.rs", "Json(summary)"));
        route.summary = Some("Should be dropped with parent.".to_owned());
        let result = app
            .submit_fragment(
                &route_batch.claim_id,
                &DraftFragment::Route(Box::new(route)),
            )
            .expect("submit route with bad operation");
        assert_eq!(result.proposed, 3);
        assert_eq!(result.kept, 1);
        assert_eq!(result.dropped, 2);
        assert_conservation(&result);
        let drops: Vec<(&str, &str, &str)> = result
            .drops
            .iter()
            .map(|drop| {
                (
                    drop.pointer.as_str(),
                    drop.drop_reason.as_str(),
                    drop.element_kind.as_str(),
                )
            })
            .collect();
        assert_eq!(
            drops,
            vec![
                ("/paths/GET ~1api~1runs", "snippetMismatch", "operation"),
                (
                    "/paths/GET ~1api~1runs/summary",
                    "anchorMismatch",
                    "description"
                ),
            ]
        );
        assert_eq!(
            result
                .kept_elements
                .iter()
                .map(|element| element.pointer.as_str())
                .collect::<Vec<_>>(),
            vec!["/paths/GET ~1api~1runs/responses/200"]
        );
    }

    #[test]
    fn submit_wrong_claim_and_task_not_claimed_persist_nothing() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let schema_batch = app.next(Some(TaskKind::Schema), 10).expect("claim schema");
        let fragment = DraftFragment::Schema(t43_schema_fragment());

        let err = app
            .submit_fragment("wrong-claim", &fragment)
            .expect_err("wrong claim must fail");
        assert!(matches!(
            err,
            AppError::TaskNotClaimed {
                ref task_id,
                ref claim_id,
                ref status,
            } if task_id == "schema:RunSummary"
                && claim_id == "wrong-claim"
                && status == "claimed"
        ));
        {
            let store = app.store().expect("store");
            assert_eq!(store.count_verified_fragments().expect("count"), 0);
            assert_eq!(store.count_kept_elements().expect("count"), 0);
            assert_eq!(store.count_drops().expect("count"), 0);
            let task = store
                .get_task("schema:RunSummary")
                .expect("get task")
                .expect("task row");
            assert_eq!(task.status, TaskStatus::Claimed);
            assert_eq!(
                task.claim_id.as_deref(),
                Some(schema_batch.claim_id.as_str())
            );
        }

        // Invalid JSON also fails before mutating anything.
        let err = app
            .submit(&schema_batch.claim_id, "{not json")
            .expect_err("invalid json");
        assert!(matches!(err, AppError::Json(_)));
        assert_eq!(
            app.store()
                .expect("store")
                .count_verified_fragments()
                .expect("count"),
            0
        );

        // The correct claim still completes cleanly afterwards.
        let result = app
            .submit_fragment(&schema_batch.claim_id, &fragment)
            .expect("correct claim succeeds");
        assert_eq!(result.kept, 5);
        let (count_before, drops_before) = {
            let store = app.store().expect("store");
            (
                store.count_verified_fragments().expect("count"),
                store.count_drops().expect("count"),
            )
        };

        // Submitting again after the task is done is rejected with the
        // current status and changes nothing.
        let err = app
            .submit_fragment("another-claim", &fragment)
            .expect_err("done task is not claimed");
        assert!(matches!(
            err,
            AppError::TaskNotClaimed { ref status, .. } if status == "done"
        ));
        let store = app.store().expect("store");
        assert_eq!(
            store.count_verified_fragments().expect("count"),
            count_before
        );
        assert_eq!(store.count_drops().expect("count"), drops_before);
    }

    #[test]
    fn submit_requeue_updates_canonical_fragment_and_completes_requeue_task() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
        let mut route = t43_full_route();
        let first = app
            .submit_fragment(
                &route_batch.claim_id,
                &DraftFragment::Route(Box::new(route.clone())),
            )
            .expect("first route submit");
        assert_eq!(first.dropped, 0);

        let mut requeue =
            Task::pending("requeue:GET /api/runs", TaskKind::Requeue, "GET /api/runs");
        requeue.payload_json = Some(
            TaskPayload::Requeue(RequeuePayload::new(
                "requeue:GET /api/runs",
                "GET /api/runs",
                "unexpectedStatus",
            ))
            .to_json()
            .expect("requeue payload"),
        );
        app.store_mut()
            .expect("store")
            .enqueue_task(&requeue)
            .expect("enqueue requeue");
        let requeue_batch = app
            .next(Some(TaskKind::Requeue), 10)
            .expect("claim requeue");
        assert_eq!(requeue_batch.tasks.len(), 1);
        assert_eq!(requeue_batch.tasks[0].task_id, "requeue:GET /api/runs");

        route.description = Some("Updated after probe mismatch.".to_owned());
        let updated = app
            .submit_fragment(
                &requeue_batch.claim_id,
                &DraftFragment::Route(Box::new(route)),
            )
            .expect("requeue submit");
        assert_eq!(updated.task_id, "route:GET /api/runs");
        assert_eq!(updated.claim_id, requeue_batch.claim_id);
        assert_conservation(&updated);

        let store = app.store().expect("store");
        let canonical = store
            .get_verified_fragment("route:GET /api/runs")
            .expect("get canonical")
            .expect("canonical row");
        assert!(
            canonical
                .fragment_json
                .contains("Updated after probe mismatch.")
        );
        let requeue_row = store
            .get_task("requeue:GET /api/runs")
            .expect("get requeue")
            .expect("requeue row");
        assert_eq!(requeue_row.status, TaskStatus::Done);
        let canonical_row = store
            .get_task("route:GET /api/runs")
            .expect("get canonical task")
            .expect("canonical task row");
        assert_eq!(canonical_row.status, TaskStatus::Done);
    }

    #[test]
    fn assemble_rejects_dangling_ref_without_writing_files() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
        let mut route = t43_minimal_route(
            cite_t43("src/server.rs", "        .route(\"/api/runs\""),
            cite_t43("src/server.rs", "Json(summary)"),
        );
        route.responses = BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                content_type: Some("application/json".to_owned()),
                schema_ref: Some("MissingSchema".to_owned()),
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: cite_t43("src/server.rs", "Json(summary)"),
                description: None,
            },
        )]);
        let result = app
            .submit_fragment(
                &route_batch.claim_id,
                &DraftFragment::Route(Box::new(route)),
            )
            .expect("submit route with dangling ref");
        assert_eq!(result.dropped, 0);

        let err = app.assemble(false).expect_err("dangling ref must fail");
        assert!(matches!(
            err,
            AppError::Emit(EmitError::DanglingRef {
                ref pointer,
                ref target,
            }) if pointer == "/paths/GET ~1api~1runs/responses/200"
                && target == "MissingSchema"
        ));
        assert!(!repo.join(OPENAPI_FILENAME).exists());
        assert!(!repo.join(EVIDENCE_FILENAME).exists());
    }

    #[test]
    fn assemble_inline_evidence_and_repeated_runs_are_deterministic() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let (schema_result, route_result) = submit_t43_schema_and_route(&mut app);
        assert_eq!(schema_result.dropped, 0);
        assert_eq!(route_result.dropped, 0);

        let first = app.assemble(false).expect("first assemble");
        let yaml_first = fs::read_to_string(repo.join(OPENAPI_FILENAME)).expect("read yaml");
        let sidecar_first = fs::read_to_string(repo.join(EVIDENCE_FILENAME)).expect("read sidecar");
        let second = app.assemble(false).expect("second assemble");
        assert_eq!(first.yaml, second.yaml);
        assert_eq!(first.evidence_json, second.evidence_json);
        assert_eq!(first.counts, second.counts);
        assert_eq!(
            yaml_first,
            fs::read_to_string(repo.join(OPENAPI_FILENAME)).expect("read yaml again")
        );
        assert_eq!(
            sidecar_first,
            fs::read_to_string(repo.join(EVIDENCE_FILENAME)).expect("read sidecar again")
        );
        assert!(!first.yaml.contains("x-evidence"));

        let inline = app.assemble(true).expect("inline assemble");
        assert!(inline.yaml.contains("x-evidence:"));
        assert!(inline.yaml.contains("evidence: \"cited\""));
        assert_eq!(inline.evidence_json, first.evidence_json);
        assert_eq!(inline.counts, first.counts);
        assert_eq!(
            fs::read_to_string(repo.join(OPENAPI_FILENAME)).expect("read inline yaml"),
            inline.yaml
        );
    }

    #[test]
    fn assemble_empty_workspace_and_partial_schema_only_workspace() {
        let (_dir, repo) = t43_axum_repo();
        let app = App::init(&repo).expect("init workspace");
        let empty = app.assemble(false).expect("assemble empty workspace");
        assert_eq!(empty.paths, 0);
        assert_eq!(empty.routes, 0);
        assert_eq!(empty.schemas, 0);
        assert!(empty.yaml.contains("paths: {}"));
        assert!(empty.yaml.contains("openapi: \"3.1.0\""));

        let (_dir2, repo2) = t43_axum_repo();
        let mut app2 = App::init(&repo2).expect("init workspace");
        app2.discover(&[]).expect("discover");
        let schema_batch = app2.next(Some(TaskKind::Schema), 10).expect("claim schema");
        app2.submit_fragment(
            &schema_batch.claim_id,
            &DraftFragment::Schema(t43_schema_fragment()),
        )
        .expect("submit schema");
        let schema_only = app2.assemble(false).expect("assemble schema only");
        assert_eq!(schema_only.paths, 0);
        assert_eq!(schema_only.routes, 0);
        assert_eq!(schema_only.schemas, 1);
        assert!(schema_only.yaml.contains("paths: {}"));
        assert!(schema_only.yaml.contains("components:"));
        assert!(schema_only.yaml.contains("RunSummary:"));
        assert!(!schema_only.yaml.contains("\"/api/runs\""));
    }

    #[test]
    fn submit_unsupported_framework_uses_empty_fail_closed_anchor_rules() {
        let (_dir, repo) = write_repo(&[("src/server.rs", T43_UNSUPPORTED_SOURCE)]);
        let mut app = App::init(&repo).expect("init workspace");
        let meta = app
            .store()
            .expect("store")
            .get_meta()
            .expect("meta")
            .expect("meta row");
        assert_eq!(meta.adapters_json, "[]");
        let operation_citation = cite_in_source(
            T43_UNSUPPORTED_SOURCE,
            "src/server.rs",
            "router.route(\"/api/runs\"",
        );
        let input = RouteTaskInput::new(
            Method::Get,
            "/api/runs",
            Transport::Http,
            DiscoverySource::AdapterStatic,
            operation_citation,
            None,
        );
        let task = build_route_task(&input, &[]).expect("build route task");
        app.store_mut()
            .expect("store")
            .enqueue_task(&task)
            .expect("enqueue route");
        let batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
        let route = t43_minimal_route(
            cite_in_source(
                T43_UNSUPPORTED_SOURCE,
                "src/server.rs",
                "router.route(\"/api/runs\"",
            ),
            cite_in_source(
                T43_UNSUPPORTED_SOURCE,
                "src/server.rs",
                "let response = Json(summary);",
            ),
        );
        let result = app
            .submit_fragment(&batch.claim_id, &DraftFragment::Route(Box::new(route)))
            .expect("submit unsupported route");
        assert_eq!(result.proposed, 2);
        assert_eq!(result.kept, 1);
        assert_eq!(result.dropped, 1);
        assert_eq!(result.drops[0].drop_reason, "anchorMismatch");
        assert_eq!(
            result.drops[0].pointer,
            "/paths/GET ~1api~1runs/responses/200"
        );
    }

    #[test]
    fn submit_rejects_schema_source_kind_mismatch_without_mutating() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        let input = SchemaTaskInput::new(
            "RunSummary",
            SourceKind::LlmDraft,
            cite_t43("src/server.rs", "pub struct RunSummary {"),
        );
        let task = build_schema_task(&input, &[]).expect("build llm schema task");
        app.store_mut()
            .expect("store")
            .enqueue_task(&task)
            .expect("enqueue schema task");
        let batch = app.next(Some(TaskKind::Schema), 10).expect("claim schema");
        assert_eq!(
            batch.tasks[0].source_kind,
            Some(SourceKind::LlmDraft),
            "task payload records llm_draft"
        );

        // The task was claimed as llm_draft; the fragment must not be able to
        // self-declare deterministic_static and bypass the citation gate.
        let mut fragment = t43_schema_fragment();
        assert_eq!(fragment.source_kind, SourceKind::DeterministicStatic);
        let err = app
            .submit_fragment(&batch.claim_id, &DraftFragment::Schema(fragment.clone()))
            .expect_err("source_kind mismatch must be rejected");
        assert!(matches!(
            err,
            AppError::SourceKindMismatch {
                ref task_id,
                expected: SourceKind::LlmDraft,
                submitted: SourceKind::DeterministicStatic,
            } if task_id == "schema:RunSummary"
        ));
        {
            let store = app.store().expect("store");
            assert_eq!(store.count_verified_fragments().expect("count"), 0);
            assert_eq!(store.count_kept_elements().expect("count"), 0);
            assert_eq!(store.count_drops().expect("count"), 0);
            let row = store
                .get_task("schema:RunSummary")
                .expect("get task")
                .expect("task row");
            assert_eq!(row.status, TaskStatus::Claimed);
            assert_eq!(row.claim_id.as_deref(), Some(batch.claim_id.as_str()));
        }

        // A matching llm_draft fragment still completes normally.
        fragment.source_kind = SourceKind::LlmDraft;
        let result = app
            .submit_fragment(&batch.claim_id, &DraftFragment::Schema(fragment))
            .expect("matching source_kind accepted");
        assert_eq!(result.dropped, 0);
        assert_eq!(result.kept, 5);
    }

    #[test]
    fn assemble_remaps_dropped_route_parameter_evidence_indices() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");

        let mut bad_limit = cite_t43("src/server.rs", "let limit = 10u64;");
        bad_limit.snippet = "not the real line".to_owned();
        let value_citation = cite_t43("src/server.rs", "let value = 1u64;");
        let tags_citation = cite_t43("src/server.rs", "let tags = vec![\"a\"];");
        let mut route = t43_minimal_route(
            cite_t43("src/server.rs", "        .route(\"/api/runs\""),
            cite_t43("src/server.rs", "Json(summary)"),
        );
        route.parameters = vec![
            ParameterDraft {
                name: "limit".to_owned(),
                location: ParameterLocation::Query,
                required: false,
                schema_type: SchemaType::Integer,
                citation: bad_limit,
                description: None,
            },
            ParameterDraft {
                name: "value".to_owned(),
                location: ParameterLocation::Query,
                required: false,
                schema_type: SchemaType::Integer,
                citation: value_citation.clone(),
                description: Some("Surviving first parameter.".to_owned()),
            },
            ParameterDraft {
                name: "tags".to_owned(),
                location: ParameterLocation::Query,
                required: false,
                schema_type: SchemaType::Array,
                citation: tags_citation.clone(),
                description: Some("Surviving second parameter.".to_owned()),
            },
        ];
        let result = app
            .submit_fragment(
                &route_batch.claim_id,
                &DraftFragment::Route(Box::new(route)),
            )
            .expect("submit route with dropped parameter 0");
        assert_eq!(result.dropped, 1);
        assert_eq!(
            result.drops[0].pointer,
            "/paths/GET ~1api~1runs/parameters/0"
        );
        assert_conservation(&result);

        let assembled = app.assemble(false).expect("assemble compacted route");
        assert_eq!(assembled.paths, 1);
        assert_eq!(assembled.routes, 1);
        assert!(assembled.yaml.contains("name: \"value\""));
        assert!(assembled.yaml.contains("name: \"tags\""));
        assert!(!assembled.yaml.contains("name: \"limit\""));

        let sidecar: serde_json::Value =
            serde_json::from_str(&assembled.evidence_json).expect("sidecar json");
        let elements = sidecar["elements"].as_object().expect("elements object");
        let base = "/paths/GET ~1api~1runs";
        let p0 = format!("{base}/parameters/0");
        let p1 = format!("{base}/parameters/1");
        assert_eq!(
            elements[p0.as_str()]["citation"]["start_line"],
            serde_json::json!(value_citation.start_line)
        );
        assert_eq!(
            elements[p1.as_str()]["citation"]["start_line"],
            serde_json::json!(tags_citation.start_line)
        );
        assert_eq!(
            elements[format!("{base}/parameters/0/description").as_str()]["evidence"],
            "inferred"
        );
        assert_eq!(
            elements[format!("{base}/parameters/1/description").as_str()]["evidence"],
            "inferred"
        );
        assert!(!elements.contains_key(&format!("{base}/parameters/2")));
        assert!(!elements.contains_key(&format!("{base}/parameters/2/description")));
    }

    #[test]
    fn anchor_identifier_from_pointer_handles_items_names_and_nested_arrays() {
        // Real names called `items` under every structural parent keep their
        // own identifier.
        assert_eq!(
            anchor_identifier_from_pointer("/components/schemas/RunSummary/properties/items"),
            "items"
        );
        assert_eq!(
            anchor_identifier_from_pointer("/components/schemas/items"),
            "items"
        );
        assert_eq!(
            anchor_identifier_from_pointer("/paths/GET ~1api/responses/200/headers/items"),
            "items"
        );
        assert_eq!(
            anchor_identifier_from_pointer("/paths/GET ~1api/responses/200/properties/items"),
            "items"
        );
        // Item markers (including nested multi-dimensional arrays) walk back
        // to the owning property/header/schema identifier.
        assert_eq!(
            anchor_identifier_from_pointer("/components/schemas/RunSummary/properties/tags/items"),
            "tags"
        );
        assert_eq!(
            anchor_identifier_from_pointer(
                "/components/schemas/RunSummary/properties/tags/items/items"
            ),
            "tags"
        );
        assert_eq!(
            anchor_identifier_from_pointer("/components/schemas/RunSummary/properties/items/items"),
            "items"
        );
        assert_eq!(
            anchor_identifier_from_pointer(
                "/paths/GET ~1api/requestBody/properties/tags/items/items"
            ),
            "tags"
        );
    }

    #[test]
    fn submit_requeue_drops_are_attributed_to_canonical_task() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
        app.submit_fragment(
            &route_batch.claim_id,
            &DraftFragment::Route(Box::new(t43_full_route())),
        )
        .expect("first route submit");

        let mut requeue =
            Task::pending("requeue:GET /api/runs", TaskKind::Requeue, "GET /api/runs");
        requeue.payload_json = Some(
            TaskPayload::Requeue(RequeuePayload::new(
                "requeue:GET /api/runs",
                "GET /api/runs",
                "unexpectedStatus",
            ))
            .to_json()
            .expect("requeue payload"),
        );
        app.store_mut()
            .expect("store")
            .enqueue_task(&requeue)
            .expect("enqueue requeue");
        let requeue_batch = app
            .next(Some(TaskKind::Requeue), 10)
            .expect("claim requeue");

        let mut bad_response = cite_t43("src/server.rs", "Json(summary)");
        bad_response.snippet = "not the real response line".to_owned();
        let route = t43_minimal_route(
            cite_t43("src/server.rs", "        .route(\"/api/runs\""),
            bad_response,
        );
        let result = app
            .submit_fragment(
                &requeue_batch.claim_id,
                &DraftFragment::Route(Box::new(route)),
            )
            .expect("requeue submit with drop");
        assert_eq!(result.task_id, "route:GET /api/runs");
        assert_eq!(result.dropped, 1);
        assert_eq!(
            result.drops[0].pointer,
            "/paths/GET ~1api~1runs/responses/200"
        );

        let store = app.store().expect("store");
        let canonical_drops = store
            .list_drops_for_task("route:GET /api/runs")
            .expect("canonical drops");
        assert_eq!(canonical_drops.len(), 1);
        assert_eq!(
            canonical_drops[0].pointer,
            "/paths/GET ~1api~1runs/responses/200"
        );
        assert!(
            store
                .list_drops_for_task("requeue:GET /api/runs")
                .expect("requeue drops")
                .is_empty()
        );
        let requeue_row = store
            .get_task("requeue:GET /api/runs")
            .expect("get requeue")
            .expect("requeue row");
        // The drop-heavy submission stored the partial fragment and drops but
        // did NOT complete the requeue lease, so the agent can resubmit the
        // corrected fragment under the same claim_id.
        assert_eq!(requeue_row.status, TaskStatus::Claimed);
        assert_eq!(
            requeue_row.claim_id.as_deref(),
            Some(requeue_batch.claim_id.as_str())
        );
    }

    #[test]
    fn submit_requeue_requires_canonical_task_row() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        let mut requeue =
            Task::pending("requeue:GET /api/runs", TaskKind::Requeue, "GET /api/runs");
        requeue.payload_json = Some(
            TaskPayload::Requeue(RequeuePayload::new(
                "requeue:GET /api/runs",
                "GET /api/runs",
                "unexpectedStatus",
            ))
            .to_json()
            .expect("requeue payload"),
        );
        app.store_mut()
            .expect("store")
            .enqueue_task(&requeue)
            .expect("enqueue requeue");
        let batch = app
            .next(Some(TaskKind::Requeue), 10)
            .expect("claim requeue");
        let route = t43_minimal_route(
            cite_t43("src/server.rs", "        .route(\"/api/runs\""),
            cite_t43("src/server.rs", "Json(summary)"),
        );
        let err = app
            .submit_fragment(&batch.claim_id, &DraftFragment::Route(Box::new(route)))
            .expect_err("missing canonical task must be rejected");
        assert!(matches!(
            err,
            AppError::TaskNotFound { ref task_id } if task_id == "route:GET /api/runs"
        ));
        let store = app.store().expect("store");
        assert_eq!(store.count_verified_fragments().expect("count"), 0);
        assert_eq!(store.count_drops().expect("count"), 0);
        let row = store
            .get_task("requeue:GET /api/runs")
            .expect("get requeue")
            .expect("requeue row");
        assert_eq!(row.status, TaskStatus::Claimed);
    }

    #[test]
    fn assemble_omits_route_whose_operation_was_dropped() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
        let mut bad_operation = cite_t43("src/server.rs", "        .route(\"/api/runs\"");
        bad_operation.snippet = "not the route line".to_owned();
        let route = t43_minimal_route(bad_operation, cite_t43("src/server.rs", "Json(summary)"));
        let result = app
            .submit_fragment(
                &route_batch.claim_id,
                &DraftFragment::Route(Box::new(route)),
            )
            .expect("submit route with dropped operation");
        assert_eq!(result.proposed, 2);
        assert_eq!(result.kept, 1);
        assert_eq!(result.dropped, 1);
        assert_conservation(&result);

        let assembled = app.assemble(false).expect("assemble omitted operation");
        assert_eq!(assembled.paths, 0);
        assert_eq!(assembled.routes, 0);
        assert!(assembled.yaml.contains("paths: {}"));
        assert!(!assembled.yaml.contains("/api/runs"));
        let sidecar: serde_json::Value =
            serde_json::from_str(&assembled.evidence_json).expect("sidecar json");
        assert_eq!(
            sidecar["elements"].as_object().map(serde_json::Map::len),
            Some(0)
        );
    }

    #[test]
    fn assemble_schema_with_dropped_properties_has_complete_evidence() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        let declaration = cite_t43("src/server.rs", "pub struct RunSummary {");
        let input = SchemaTaskInput::new("RunSummary", SourceKind::LlmDraft, declaration.clone())
            .with_property_span("id", cite_t43("src/server.rs", "pub id: String,"));
        let task = build_schema_task(&input, &[]).expect("build llm schema task");
        app.store_mut()
            .expect("store")
            .enqueue_task(&task)
            .expect("enqueue schema task");
        let schema_batch = app.next(Some(TaskKind::Schema), 10).expect("claim schema");

        let mut bad_seed = cite_t43("src/server.rs", "    pub seed: u64,");
        bad_seed.snippet = "not the real field line".to_owned();
        let schema = SchemaFragment {
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: SourceKind::LlmDraft,
            citation: declaration,
            description: Some("Summary metadata for a simulation run.".to_owned()),
            properties: BTreeMap::from([
                (
                    "id".to_owned(),
                    PropertyDraft {
                        schema_type: SchemaType::String,
                        required: true,
                        citation: cite_t43("src/server.rs", "pub id: String,"),
                        description: None,
                        properties: BTreeMap::new(),
                        items: None,
                    },
                ),
                (
                    "seed".to_owned(),
                    PropertyDraft {
                        schema_type: SchemaType::Integer,
                        required: true,
                        citation: bad_seed,
                        description: Some("Dropped child description.".to_owned()),
                        properties: BTreeMap::new(),
                        items: None,
                    },
                ),
            ]),
        };
        let result = app
            .submit_fragment(&schema_batch.claim_id, &DraftFragment::Schema(schema))
            .expect("submit schema with dropped property");
        assert_eq!(result.proposed, 5);
        assert_eq!(result.kept, 3);
        assert_eq!(result.dropped, 2);
        assert_conservation(&result);

        let assembled = app.assemble(false).expect("assemble pruned schema");
        assert_eq!(assembled.schemas, 1);
        assert!(assembled.yaml.contains("RunSummary:"));
        assert!(assembled.yaml.contains("id:"));
        assert!(!assembled.yaml.contains("seed:"));
        assert!(!assembled.yaml.contains("Dropped child description."));

        let sidecar: serde_json::Value =
            serde_json::from_str(&assembled.evidence_json).expect("sidecar json");
        let elements = sidecar["elements"].as_object().expect("elements object");
        let keys: Vec<&str> = elements.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            vec![
                "/components/schemas/RunSummary",
                "/components/schemas/RunSummary/description",
                "/components/schemas/RunSummary/properties/id",
            ]
        );
        assert_eq!(
            elements["/components/schemas/RunSummary"]["evidence"],
            "cited"
        );
        assert_eq!(
            elements["/components/schemas/RunSummary/description"]["evidence"],
            "inferred"
        );
        assert_eq!(
            elements["/components/schemas/RunSummary/properties/id"]["evidence"],
            "cited"
        );
        assert_eq!(assembled.counts.evidence_elements, 3);
    }

    #[test]
    fn assemble_rejects_malformed_stored_fragment_and_evidence_json() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        let fragment = DraftFragment::Schema(t43_schema_fragment());
        let mut bad_fragment =
            verified_fragment_from_draft(&fragment, "{}", 0, "2026-01-01T00:00:00Z").expect("row");
        bad_fragment.fragment_json = "{not json".to_owned();
        app.store_mut()
            .expect("store")
            .upsert_verified_fragment(&bad_fragment)
            .expect("upsert bad fragment");
        let err = app.assemble(false).expect_err("malformed fragment_json");
        assert!(matches!(
            err,
            AppError::InvalidStoredFragment { ref reason, .. }
                if reason.contains("fragment_json")
        ));

        let bad_evidence =
            verified_fragment_from_draft(&fragment, "{not json", 0, "2026-01-01T00:00:00Z")
                .expect("row");
        app.store_mut()
            .expect("store")
            .upsert_verified_fragment(&bad_evidence)
            .expect("upsert bad evidence");
        let err = app.assemble(false).expect_err("malformed evidence_json");
        assert!(matches!(
            err,
            AppError::InvalidStoredFragment { ref reason, .. }
                if reason.contains("evidence_json")
        ));
        assert!(!repo.join(OPENAPI_FILENAME).exists());
        assert!(!repo.join(EVIDENCE_FILENAME).exists());
    }

    #[test]
    fn assemble_validates_stored_row_metadata_against_fragment_and_evidence() {
        type Mutation = (
            &'static str,
            Box<dyn Fn(&mut VerifiedFragment, &mut FragmentEvidence)>,
        );
        let cases: Vec<Mutation> = vec![
            (
                "row kind",
                Box::new(|row: &mut VerifiedFragment, _: &mut FragmentEvidence| {
                    row.kind = "route".to_owned();
                }),
            ),
            (
                "row task_id",
                Box::new(|row: &mut VerifiedFragment, _: &mut FragmentEvidence| {
                    row.task_id = "schema:Other".to_owned();
                }),
            ),
            (
                "row target_key",
                Box::new(|row: &mut VerifiedFragment, _: &mut FragmentEvidence| {
                    row.target_key = "Other".to_owned();
                }),
            ),
            (
                "evidence task_id",
                Box::new(
                    |_: &mut VerifiedFragment, evidence: &mut FragmentEvidence| {
                        evidence.task_id = "schema:Other".to_owned();
                    },
                ),
            ),
            (
                "evidence kind",
                Box::new(
                    |_: &mut VerifiedFragment, evidence: &mut FragmentEvidence| {
                        evidence.kind = "route".to_owned();
                    },
                ),
            ),
            (
                "evidence target_key",
                Box::new(
                    |_: &mut VerifiedFragment, evidence: &mut FragmentEvidence| {
                        evidence.target_key = "Other".to_owned();
                    },
                ),
            ),
        ];
        for (needle, mutate) in cases {
            let (_dir, repo) = t43_axum_repo();
            let mut app = App::init(&repo).expect("init workspace");
            let fragment = DraftFragment::Schema(t43_schema_fragment());
            let mut evidence = FragmentEvidence {
                task_id: fragment.task_id().to_owned(),
                kind: fragment.kind().as_str().to_owned(),
                target_key: fragment.target_key(),
                kept: Vec::new(),
            };
            let mut row = verified_fragment_from_draft(&fragment, "{}", 0, "2026-01-01T00:00:00Z")
                .expect("row");
            mutate(&mut row, &mut evidence);
            row.evidence_json = serde_json::to_string(&evidence).expect("evidence json");
            app.store_mut()
                .expect("store")
                .upsert_verified_fragment(&row)
                .expect("upsert mutated row");
            let err = app
                .assemble(false)
                .expect_err("mismatched stored metadata must be rejected");
            assert!(
                matches!(
                    err,
                    AppError::InvalidStoredFragment { ref reason, .. }
                        if reason.contains(needle)
                ),
                "expected InvalidStoredFragment mentioning {needle:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn assemble_rejects_conflicting_security_scheme() {
        const CONFLICT_SOURCE: &str = r#"use axum::{Router, routing::get, Json};
use serde::Serialize;

pub fn build() -> Router {
    Router::new()
        .route("/api/a", get(get_a))
        .route("/api/b", get(get_b))
}

async fn get_a() -> Json<String> {
    Json("a".to_owned())
}

async fn get_b() -> Json<String> {
    Json("b".to_owned())
}

fn require_write_gate() -> bool {
    true
}
"#;
        let (_dir, repo) = write_repo(&[
            ("Cargo.toml", AXUM_CARGO),
            ("src/server.rs", CONFLICT_SOURCE),
        ]);
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let batch = app.next(Some(TaskKind::Route), 10).expect("claim routes");
        assert_eq!(batch.tasks.len(), 2);

        let specs = [
            ("/api/a", "async fn get_a()", "Json(\"a\"", "bearer", None),
            (
                "/api/b",
                "async fn get_b()",
                "Json(\"b\"",
                "api_key",
                Some("X-API-Key"),
            ),
        ];
        for (path, handler_needle, response_needle, scheme, header_name) in specs {
            let mut responses = BTreeMap::new();
            responses.insert(
                "200".to_owned(),
                ResponseDraft {
                    content_type: Some("application/json".to_owned()),
                    schema_ref: None,
                    properties: BTreeMap::new(),
                    headers: BTreeMap::new(),
                    citation: cite_in_source(CONFLICT_SOURCE, "src/server.rs", response_needle),
                    description: None,
                },
            );
            let route = RouteFragment {
                task_id: format!("route:GET {path}"),
                method: Method::Get,
                path: path.to_owned(),
                transport: Transport::Http,
                operation_citation: cite_in_source(
                    CONFLICT_SOURCE,
                    "src/server.rs",
                    &format!(".route(\"{path}\""),
                ),
                handler_citation: cite_in_source(CONFLICT_SOURCE, "src/server.rs", handler_needle),
                summary: None,
                description: None,
                security: Some(SecurityDraft {
                    scheme: scheme.to_owned(),
                    name: "sharedAuth".to_owned(),
                    header_name: header_name.map(str::to_owned),
                    citation: cite_in_source(
                        CONFLICT_SOURCE,
                        "src/server.rs",
                        "fn require_write_gate()",
                    ),
                }),
                parameters: Vec::new(),
                request_body: None,
                responses,
            };
            let result = app
                .submit_fragment(&batch.claim_id, &DraftFragment::Route(Box::new(route)))
                .expect("submit route");
            assert_eq!(result.dropped, 0);
            assert_eq!(result.kept, 3);
        }

        let err = app
            .assemble(false)
            .expect_err("conflicting scheme must fail");
        assert!(matches!(
            err,
            AppError::Emit(EmitError::ConflictingSecurityScheme { ref name })
                if name == "sharedAuth"
        ));
        assert!(!repo.join(OPENAPI_FILENAME).exists());
        assert!(!repo.join(EVIDENCE_FILENAME).exists());
    }

    #[test]
    fn assemble_end_to_end_inline_route_emits_nested_fields_and_evidence() {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");

        let request_body = RequestBodyDraft {
            content_type: "application/json".to_owned(),
            schema_ref: None,
            properties: BTreeMap::from([(
                "seed".to_owned(),
                PropertyDraft {
                    schema_type: SchemaType::Integer,
                    required: true,
                    citation: cite_t43("src/server.rs", "    pub seed: u64,"),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                },
            )]),
            citation: cite_t43("src/server.rs", "let ok = true;"),
            description: None,
        };
        let response = ResponseDraft {
            content_type: Some("application/json".to_owned()),
            schema_ref: None,
            properties: BTreeMap::from([
                (
                    "ok".to_owned(),
                    PropertyDraft {
                        schema_type: SchemaType::Boolean,
                        required: true,
                        citation: cite_t43("src/server.rs", "let ok = true;"),
                        description: None,
                        properties: BTreeMap::new(),
                        items: None,
                    },
                ),
                (
                    "tags".to_owned(),
                    PropertyDraft {
                        schema_type: SchemaType::Array,
                        required: false,
                        citation: cite_t43("src/server.rs", "let tags = vec![\"a\"];"),
                        description: None,
                        properties: BTreeMap::new(),
                        items: Some(Box::new(PropertyDraft {
                            schema_type: SchemaType::String,
                            required: false,
                            citation: cite_t43("src/server.rs", "let tags = vec![\"a\"];"),
                            description: None,
                            properties: BTreeMap::new(),
                            items: None,
                        })),
                    },
                ),
            ]),
            headers: BTreeMap::new(),
            citation: cite_t43("src/server.rs", "Json(summary)"),
            description: None,
        };
        let route = RouteFragment {
            task_id: "route:GET /api/runs".to_owned(),
            method: Method::Get,
            path: "/api/runs".to_owned(),
            transport: Transport::Http,
            operation_citation: cite_t43("src/server.rs", "        .route(\"/api/runs\""),
            handler_citation: cite_t43("src/server.rs", "async fn get_runs()"),
            summary: None,
            description: None,
            security: None,
            parameters: Vec::new(),
            request_body: Some(request_body),
            responses: BTreeMap::from([("200".to_owned(), response)]),
        };
        let result = app
            .submit_fragment(
                &route_batch.claim_id,
                &DraftFragment::Route(Box::new(route)),
            )
            .expect("submit inline route");
        assert_eq!(result.dropped, 0);
        assert_conservation(&result);
        assert_eq!(result.kept, 7);

        let assembled = app.assemble(false).expect("assemble inline route");
        assert_eq!(assembled.paths, 1);
        assert_eq!(assembled.routes, 1);
        assert_eq!(assembled.schemas, 0);
        assert!(assembled.yaml.contains("\"/api/runs\":"));
        assert!(assembled.yaml.contains("requestBody:"));
        assert!(assembled.yaml.contains("seed:"));
        assert!(assembled.yaml.contains("ok:"));
        assert!(assembled.yaml.contains("tags:"));
        assert!(assembled.yaml.contains("items:"));

        let sidecar: serde_json::Value =
            serde_json::from_str(&assembled.evidence_json).expect("sidecar json");
        let elements = sidecar["elements"].as_object().expect("elements object");
        let base = "/paths/GET ~1api~1runs";
        let expected = [
            format!("{base}/requestBody"),
            format!("{base}/requestBody/properties/seed"),
            format!("{base}/responses/200"),
            format!("{base}/responses/200/properties/ok"),
            format!("{base}/responses/200/properties/tags"),
            format!("{base}/responses/200/properties/tags/items"),
        ];
        for pointer in &expected {
            let entry = elements
                .get(pointer.as_str())
                .unwrap_or_else(|| panic!("missing evidence for {pointer}"));
            assert_eq!(entry["citation"]["file"], "src/server.rs");
        }
        for kept in &result.kept_elements {
            assert!(
                elements.contains_key(kept.pointer.as_str()),
                "kept pointer {} missing from sidecar",
                kept.pointer
            );
        }
    }

    #[test]
    fn assemble_writes_temp_siblings_and_cleans_up_on_failure() {
        let (_dir, repo) = t43_axum_repo();
        let app = App::init(&repo).expect("init workspace");

        let temp_entries = |repo: &Path| -> Vec<String> {
            fs::read_dir(repo)
                .expect("read repo")
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| {
                    name.starts_with(".openapi.yaml.tmp")
                        || name.starts_with(".evidence.json.tmp")
                        || name.starts_with(".openapi.yaml.bak")
                        || name.starts_with(".evidence.json.bak")
                })
                .collect()
        };

        // First assemble a good pair so rollback has an old pair to preserve.
        app.assemble(false).expect("initial assemble");
        let old_openapi = fs::read(repo.join(OPENAPI_FILENAME)).expect("old openapi");
        let old_evidence = fs::read(repo.join(EVIDENCE_FILENAME)).expect("old evidence");

        // Make the final evidence rename fail (a directory blocks rename to
        // `evidence.json`): the old openapi.yaml must be restored, the
        // blocking directory left untouched, and temp siblings cleaned up.
        fs::remove_file(repo.join(EVIDENCE_FILENAME)).expect("remove old evidence");
        fs::create_dir(repo.join(EVIDENCE_FILENAME)).expect("blocking directory");
        let err = app.assemble(false).expect_err("rename failure must error");
        assert!(matches!(err, AppError::Io(_)));
        assert_eq!(
            fs::read(repo.join(OPENAPI_FILENAME)).expect("restored openapi"),
            old_openapi,
            "old openapi.yaml must be restored after second-rename failure"
        );
        assert!(repo.join(EVIDENCE_FILENAME).is_dir());
        assert!(
            temp_entries(&repo).is_empty(),
            "temp files leaked after failure: {:?}",
            temp_entries(&repo)
        );
        let _ = old_evidence;

        fs::remove_dir(repo.join(EVIDENCE_FILENAME)).expect("remove blocker");
        app.assemble(false).expect("assemble succeeds");
        assert!(temp_entries(&repo).is_empty());
        assert!(repo.join(OPENAPI_FILENAME).is_file());
        assert!(repo.join(EVIDENCE_FILENAME).is_file());
    }

    #[test]
    fn assemble_commit_restores_old_pair_when_second_rename_fails() {
        let dir = tempdir().expect("tempdir");
        let out_dir = dir.path();
        let openapi_path = out_dir.join(OPENAPI_FILENAME);
        let evidence_path = out_dir.join(EVIDENCE_FILENAME);
        fs::write(&openapi_path, b"old-openapi").expect("old openapi");
        fs::write(&evidence_path, b"old-evidence").expect("old evidence");

        let openapi_tmp = out_dir.join(".new-openapi.tmp");
        let evidence_tmp = out_dir.join(".new-evidence.tmp");
        fs::write(&openapi_tmp, b"new-openapi").expect("new openapi");
        fs::write(&evidence_tmp, b"new-evidence").expect("new evidence");

        let mut calls = 0;
        let mut rename = |from: &Path, to: &Path| {
            if from == evidence_tmp && to == evidence_path {
                calls += 1;
                return Err(std::io::Error::other("injected evidence rename failure"));
            }
            fs::rename(from, to)
        };
        let err = commit_assembled_outputs(
            out_dir,
            &openapi_tmp,
            &evidence_tmp,
            &openapi_path,
            &evidence_path,
            &mut rename,
        )
        .expect_err("second rename failure must roll back");
        assert!(err.to_string().contains("injected"));
        assert_eq!(calls, 1);
        assert_eq!(fs::read(&openapi_path).expect("openapi"), b"old-openapi");
        assert_eq!(fs::read(&evidence_path).expect("evidence"), b"old-evidence");
        for entry in fs::read_dir(out_dir).expect("read out dir") {
            let name = entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned();
            assert!(
                !name.starts_with('.'),
                "temp/backup file leaked after rollback: {name}"
            );
        }
    }

    const UNSUPPORTED_ROUTE_SOURCE: &str = "pub struct Note {\n    pub id: String,\n}\n\npub fn register() {\n    let router = make();\n    router.route(\"/api/notes\", get(list_notes));\n}\n\nasync fn list_notes() -> Json<Vec<Note>> {\n    todo!()\n}\n";

    #[test]
    fn register_route_enqueues_pending_agent_task_with_payload_and_schema_index() {
        let (_dir, repo) = write_repo(&[("src/routes.rs", UNSUPPORTED_ROUTE_SOURCE)]);
        let mut app = App::init(&repo).expect("init workspace");

        // Seed one verified schema fragment so the route payload's schema
        // index is populated from verified fragments.
        let schema = SchemaFragment {
            task_id: "schema:Note".to_owned(),
            name: "Note".to_owned(),
            source_kind: SourceKind::LlmDraft,
            citation: cite_in_source(
                UNSUPPORTED_ROUTE_SOURCE,
                "src/routes.rs",
                "pub struct Note {",
            ),
            description: None,
            properties: BTreeMap::new(),
        };
        let row = verified_fragment_from_draft(
            &DraftFragment::Schema(schema),
            schema_evidence_with_kept("Note", &["/components/schemas/Note"]),
            1,
            "2026-01-01T00:00:00Z",
        )
        .expect("verified fragment row");
        app.store_mut()
            .expect("store")
            .upsert_verified_fragment(&row)
            .expect("upsert schema fragment");

        let operation = cite_in_source(
            UNSUPPORTED_ROUTE_SOURCE,
            "src/routes.rs",
            "router.route(\"/api/notes\"",
        );
        let handler = cite_in_source(
            UNSUPPORTED_ROUTE_SOURCE,
            "src/routes.rs",
            "async fn list_notes",
        );
        let input = RegisterRouteInput::new("get", "/api/notes", operation.clone())
            .with_handler_citation(handler.clone());
        let result = app.register_route(&input).expect("register fallback route");

        assert_eq!(result.task_id, "route:GET /api/notes");
        assert_eq!(result.method, Method::Get);
        assert_eq!(result.path, "/api/notes");
        assert_eq!(result.transport, Transport::Http);
        assert_eq!(result.operation_citation, operation);
        assert_eq!(result.handler_citation, Some(handler.clone()));
        assert_eq!(result.discovery_source, DiscoverySource::AgentRegistered);
        assert_eq!(result.status, TaskStatus::Pending);

        let store = app.store().expect("store");
        let tasks = store
            .list_tasks(Some(TaskKind::Route), None)
            .expect("route tasks");
        assert_eq!(tasks.len(), 1);
        let task = &tasks[0];
        assert_eq!(task.id, "route:GET /api/notes");
        assert_eq!(task.kind, TaskKind::Route);
        assert_eq!(task.target_key, "GET /api/notes");
        assert_eq!(task.transport.as_deref(), Some("http"));
        assert_eq!(task.discovery_source.as_deref(), Some("agent_registered"));
        assert_eq!(task.status, TaskStatus::Pending);
        let payload = TaskPayload::from_json(task.payload_json.as_deref().expect("payload"))
            .expect("parse route payload");
        let TaskPayload::Route(route) = payload else {
            panic!("expected route payload");
        };
        assert_eq!(route.method, Method::Get);
        assert_eq!(route.path, "/api/notes");
        assert_eq!(route.discovery_source, DiscoverySource::AgentRegistered);
        assert_eq!(route.source_spans.route_span, Some(operation));
        assert_eq!(route.source_spans.handler_span, Some(handler));
        assert_eq!(route.schema_index.len(), 1);
        assert_eq!(route.schema_index[0].name, "Note");
        assert_eq!(
            route.schema_index[0].task_id.as_deref(),
            Some("schema:Note")
        );
    }

    #[test]
    fn register_route_rejects_bad_method_path_and_citations_without_enqueuing() {
        let (_dir, repo) = write_repo(&[("src/routes.rs", UNSUPPORTED_ROUTE_SOURCE)]);
        let mut app = App::init(&repo).expect("init workspace");
        let valid = cite_in_source(
            UNSUPPORTED_ROUTE_SOURCE,
            "src/routes.rs",
            "router.route(\"/api/notes\"",
        );
        let mut bad_snippet = valid.clone();
        bad_snippet.snippet = "router.route(\"/api/notes\", get(other))".to_owned();

        let err = app
            .register_route(&RegisterRouteInput::new(
                "GET",
                "/api/notes",
                bad_snippet.clone(),
            ))
            .expect_err("snippet mismatch must fail");
        assert!(matches!(
            err,
            AppError::RegisterRoute(
                crate::adapters::fallback::RegisterRouteError::CitationFailed {
                    which: crate::adapters::fallback::CitedElement::Operation,
                    drop_reason: DropReason::SnippetMismatch,
                    ..
                }
            )
        ));

        let err = app
            .register_route(&RegisterRouteInput::new(
                "FETCH",
                "/api/notes",
                valid.clone(),
            ))
            .expect_err("invalid method must fail");
        assert!(matches!(
            err,
            AppError::RegisterRoute(
                crate::adapters::fallback::RegisterRouteError::InvalidMethod { ref value }
            ) if value == "FETCH"
        ));

        let err = app
            .register_route(&RegisterRouteInput::new("GET", "api/notes", valid.clone()))
            .expect_err("invalid path must fail");
        assert!(matches!(
            err,
            AppError::RegisterRoute(
                crate::adapters::fallback::RegisterRouteError::InvalidPath { .. }
            )
        ));

        let err = app
            .register_route(
                &RegisterRouteInput::new("GET", "/api/notes", valid)
                    .with_handler_citation(bad_snippet),
            )
            .expect_err("handler citation failure must fail");
        assert!(matches!(
            err,
            AppError::RegisterRoute(
                crate::adapters::fallback::RegisterRouteError::CitationFailed {
                    which: crate::adapters::fallback::CitedElement::Handler,
                    drop_reason: DropReason::SnippetMismatch,
                    ..
                }
            )
        ));

        let tasks = app
            .store()
            .expect("store")
            .list_tasks(None, None)
            .expect("tasks");
        assert!(
            tasks.is_empty(),
            "no task may be enqueued on failure: {tasks:?}"
        );
    }

    #[test]
    fn register_route_refuses_to_override_deterministic_discovered_route() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let citation = cite_in_source(AXUM_SOURCE, "src/server.rs", ".route(\"/api/runs\"");
        let err = app
            .register_route(&RegisterRouteInput::new("GET", "/api/runs", citation))
            .expect_err("deterministic route cannot be overridden");
        assert!(matches!(
            err,
            AppError::RegisterRoute(
                crate::adapters::fallback::RegisterRouteError::OverridesDeterministicRoute {
                    method: Method::Get,
                    ref path,
                    existing_transport: Transport::Http,
                }
            ) if path == "/api/runs"
        ));
        let tasks = app
            .store()
            .expect("store")
            .list_tasks(Some(TaskKind::Route), None)
            .expect("route tasks");
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].discovery_source.as_deref(), Some("adapter_static"));
    }

    #[test]
    fn register_route_refuses_override_without_prior_discover() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        let citation = cite_in_source(AXUM_SOURCE, "src/server.rs", ".route(\"/api/runs\"");
        let err = app
            .register_route(&RegisterRouteInput::new("GET", "/api/runs", citation))
            .expect_err("fresh adapter discovery must still detect the override");
        assert!(matches!(
            err,
            AppError::RegisterRoute(
                crate::adapters::fallback::RegisterRouteError::OverridesDeterministicRoute {
                    method: Method::Get,
                    ref path,
                    ..
                }
            ) if path == "/api/runs"
        ));
        let tasks = app
            .store()
            .expect("store")
            .list_tasks(Some(TaskKind::Route), None)
            .expect("route tasks");
        assert!(tasks.is_empty(), "nothing must be enqueued: {tasks:?}");
    }

    #[test]
    fn register_route_rejects_duplicate_agent_route_and_keeps_single_task() {
        let (_dir, repo) = write_repo(&[("src/routes.rs", UNSUPPORTED_ROUTE_SOURCE)]);
        let mut app = App::init(&repo).expect("init workspace");
        let citation = cite_in_source(
            UNSUPPORTED_ROUTE_SOURCE,
            "src/routes.rs",
            "router.route(\"/api/notes\"",
        );
        let input = RegisterRouteInput::new("GET", "/api/notes", citation);
        app.register_route(&input)
            .expect("first registration succeeds");
        let err = app
            .register_route(&input)
            .expect_err("second registration is a duplicate error");
        assert!(matches!(
            err,
            AppError::RegisterRoute(
                crate::adapters::fallback::RegisterRouteError::DuplicateAgentRegisteredRoute {
                    method: Method::Get,
                    ref path,
                }
            ) if path == "/api/notes"
        ));
        let tasks = app
            .store()
            .expect("store")
            .list_tasks(Some(TaskKind::Route), None)
            .expect("route tasks");
        assert_eq!(tasks.len(), 1);
        assert_eq!(
            tasks[0].discovery_source.as_deref(),
            Some("agent_registered")
        );
    }

    #[test]
    fn report_on_empty_workspace_is_all_zeros_and_deterministic() {
        let (_dir, repo) = axum_repo();
        let app = App::init(&repo).expect("init workspace");
        let report = app.report().expect("empty report");

        assert_eq!(report.route_coverage.total, 0);
        assert_eq!(report.route_coverage.done, 0);
        assert_eq!(report.route_coverage.pending, 0);
        assert_eq!(report.route_coverage.claimed, 0);
        assert_eq!(report.route_coverage.excluded, 0);
        assert!(report.route_coverage.excluded_reasons.is_empty());
        assert_eq!(report.drop_rate.dropped, 0);
        assert_eq!(report.drop_rate.kept, 0);
        assert_eq!(report.drop_rate.proposed, 0);
        assert_eq!(report.drop_rate.rate, Rate::from_counts(0, 0));
        assert_eq!(report.drop_rate.rate.basis_points, 0);
        assert!(report.drop_rate.by_element_kind.is_empty());
        assert!(report.drop_rate.by_drop_reason.is_empty());
        assert_eq!(report.evidence_mix.total, 0);
        assert_eq!(report.evidence_mix.static_count, 0);
        assert_eq!(report.evidence_mix.cited, 0);
        assert_eq!(report.evidence_mix.inferred, 0);
        assert_eq!(report.evidence_mix.observed, 0);
        assert_eq!(report.hygiene.requeue_tasks, 0);
        assert_eq!(report.hygiene.hygiene_findings, 0);
        assert_eq!(report.probes.runs, 0);
        assert_eq!(report.probes.finished, 0);
        assert_eq!(report.probes.unfinished, 0);
        assert!(report.probes.entries.is_empty());

        let first = serde_json::to_string(&report).expect("serialize report");
        let second =
            serde_json::to_string(&app.report().expect("report again")).expect("serialize");
        assert_eq!(first, second);
        assert!(first.contains("\"basis_points\":0"));
    }

    const REPORT_SOURCE: &str = r#"use axum::{Router, routing::get, Json};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(get_runs))
        .route_service("/operator", ServeFile::new("operator.html"))
}

async fn get_runs() -> Json<RunSummary> {
    let summary = RunSummary { id: "run".to_owned() };
    Json(summary)
}
"#;

    fn report_repo() -> (tempfile::TempDir, PathBuf) {
        write_repo(&[("Cargo.toml", AXUM_CARGO), ("src/server.rs", REPORT_SOURCE)])
    }

    #[test]
    fn report_after_full_workflow_matches_expected_counts() {
        let (_dir, repo) = report_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");

        let initial = app.report().expect("report after discover");
        assert_eq!(initial.route_coverage.total, 2);
        assert_eq!(initial.route_coverage.pending, 1);
        assert_eq!(initial.route_coverage.done, 0);
        assert_eq!(initial.route_coverage.claimed, 0);
        assert_eq!(initial.route_coverage.excluded, 1);
        assert_eq!(
            initial.route_coverage.excluded_reasons.get("route_service"),
            Some(&1)
        );
        assert_eq!(initial.hygiene.requeue_tasks, 0);
        assert_eq!(initial.hygiene.excluded, 0);
        assert_eq!(initial.evidence_mix.total, 0);

        // Submit a schema: deterministic static structural elements plus one
        // inferred description.
        let schema_batch = app.next(Some(TaskKind::Schema), 1).expect("claim schema");
        assert_eq!(schema_batch.tasks.len(), 1);
        let schema = SchemaFragment {
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: cite_in_source(REPORT_SOURCE, "src/server.rs", "pub struct RunSummary {"),
            description: Some("Run summary.".to_owned()),
            properties: BTreeMap::from([(
                "id".to_owned(),
                PropertyDraft {
                    schema_type: SchemaType::String,
                    required: true,
                    citation: cite_in_source(REPORT_SOURCE, "src/server.rs", "pub id: String,"),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                },
            )]),
        };
        let schema_result = app
            .submit_fragment(&schema_batch.claim_id, &DraftFragment::Schema(schema))
            .expect("submit schema");
        assert_eq!(schema_result.proposed, 3);
        assert_eq!(schema_result.kept, 3);
        assert_eq!(schema_result.dropped, 0);

        // Claim the route: route coverage now reports one claimed route.
        let route_batch = app.next(Some(TaskKind::Route), 1).expect("claim route");
        assert_eq!(route_batch.tasks.len(), 1);
        let claimed = app.report().expect("report after claim");
        assert_eq!(claimed.route_coverage.claimed, 1);
        assert_eq!(claimed.route_coverage.pending, 0);

        // Submit a route with one kept operation, one kept response, one
        // dropped parameter (snippet mismatch), and one dropped status code
        // (missing file).
        let mut responses = BTreeMap::new();
        responses.insert(
            "200".to_owned(),
            ResponseDraft {
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: cite_in_source(REPORT_SOURCE, "src/server.rs", "Json(summary)"),
                description: None,
            },
        );
        responses.insert(
            "201".to_owned(),
            ResponseDraft {
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: Citation {
                    file: "missing.rs".to_owned(),
                    start_line: 1,
                    end_line: 1,
                    snippet: "missing".to_owned(),
                },
                description: None,
            },
        );
        let route = RouteFragment {
            task_id: "route:GET /api/runs".to_owned(),
            method: Method::Get,
            path: "/api/runs".to_owned(),
            transport: Transport::Http,
            operation_citation: cite_in_source(
                REPORT_SOURCE,
                "src/server.rs",
                ".route(\"/api/runs\"",
            ),
            handler_citation: cite_in_source(REPORT_SOURCE, "src/server.rs", "async fn get_runs"),
            summary: None,
            description: None,
            security: None,
            parameters: vec![ParameterDraft {
                name: "limit".to_owned(),
                location: ParameterLocation::Query,
                required: false,
                schema_type: SchemaType::Integer,
                citation: Citation {
                    file: "src/server.rs".to_owned(),
                    start_line: 1,
                    end_line: 1,
                    snippet: "not the first line".to_owned(),
                },
                description: None,
            }],
            request_body: None,
            responses,
        };
        let route_result = app
            .submit_fragment(
                &route_batch.claim_id,
                &DraftFragment::Route(Box::new(route)),
            )
            .expect("submit route");
        assert_eq!(route_result.proposed, 4);
        assert_eq!(route_result.kept, 2);
        assert_eq!(route_result.dropped, 2);

        app.assemble(false).expect("assemble workspace");

        // Mark the kept 200 response evidence as observed to exercise the
        // observed grade count in the scorecard.
        {
            let store = app.store_mut().expect("store");
            let mut row = store
                .get_verified_fragment("route:GET /api/runs")
                .expect("get route fragment")
                .expect("route fragment row");
            let mut evidence: FragmentEvidence =
                serde_json::from_str(&row.evidence_json).expect("parse evidence");
            let mut changed = false;
            for kept in &mut evidence.kept {
                if kept.pointer.ends_with("/responses/200") {
                    kept.evidence = "observed:2".to_owned();
                    changed = true;
                }
            }
            assert!(changed, "expected kept 200 response evidence");
            row.evidence_json = serde_json::to_string(&evidence).expect("serialize evidence");
            store
                .upsert_verified_fragment(&row)
                .expect("update route evidence");
        }

        // Add a hygiene requeue task and a finished probe run.
        {
            let store = app.store_mut().expect("store");
            let mut requeue =
                RequeuePayload::new("requeue:GET /api/runs", "GET /api/runs", "hygiene");
            requeue.hygiene_finding = Some("missing-operation-description".to_owned());
            let mut task =
                Task::pending("requeue:GET /api/runs", TaskKind::Requeue, "GET /api/runs");
            task.discovery_source = Some(DiscoverySource::AdapterStatic.as_str().to_owned());
            task.payload_json = Some(TaskPayload::Requeue(requeue).to_json().expect("json"));
            store.enqueue_task(&task).expect("enqueue requeue");
            let probe = crate::io::store::ProbeRun {
                id: None,
                base_url: "http://127.0.0.1:8080".to_owned(),
                started_at: "2026-01-01T00:00:00Z".to_owned(),
                finished_at: Some("2026-01-01T00:00:02Z".to_owned()),
                summary_json: Some(r#"{"confirmed":2}"#.to_owned()),
            };
            store.insert_probe_run(&probe).expect("insert probe run");
        }

        let report = app.report().expect("final report");
        let coverage = &report.route_coverage;
        assert_eq!(coverage.total, 2);
        // The route submission dropped 2 elements, so it stays claimed under
        // its lease (retryable) rather than done — see App::submit_fragment.
        assert_eq!(coverage.done, 0);
        assert_eq!(coverage.pending, 0);
        assert_eq!(coverage.claimed, 1);
        assert_eq!(coverage.excluded, 1);
        assert_eq!(coverage.excluded_reasons.len(), 1);
        assert_eq!(coverage.excluded_reasons.get("route_service"), Some(&1));

        let drops = &report.drop_rate;
        assert_eq!(drops.dropped, 2);
        assert_eq!(drops.kept, 5);
        assert_eq!(drops.proposed, 7);
        assert_eq!(
            drops.rate,
            Rate {
                numerator: 2,
                denominator: 7,
                basis_points: 2857,
            }
        );
        assert_eq!(drops.by_element_kind.get("param"), Some(&1));
        assert_eq!(drops.by_element_kind.get("statusCode"), Some(&1));
        assert_eq!(drops.by_drop_reason.get("fileMissing"), Some(&1));
        assert_eq!(drops.by_drop_reason.get("snippetMismatch"), Some(&1));

        let evidence = &report.evidence_mix;
        assert_eq!(evidence.total, 5);
        assert_eq!(evidence.static_count, 2);
        assert_eq!(evidence.cited, 1);
        assert_eq!(evidence.inferred, 1);
        assert_eq!(evidence.observed, 1);

        let hygiene = &report.hygiene;
        assert_eq!(hygiene.requeue_tasks, 1);
        assert_eq!(hygiene.pending, 1);
        assert_eq!(hygiene.claimed, 0);
        assert_eq!(hygiene.done, 0);
        assert_eq!(hygiene.excluded, 0);
        assert_eq!(hygiene.by_reason.get("hygiene"), Some(&1));
        assert_eq!(hygiene.by_reason.get("route_service"), None);
        assert_eq!(hygiene.hygiene_findings, 1);
        assert_eq!(
            hygiene
                .by_hygiene_finding
                .get("missing-operation-description"),
            Some(&1)
        );

        let probes = &report.probes;
        assert_eq!(probes.runs, 1);
        assert_eq!(probes.finished, 1);
        assert_eq!(probes.unfinished, 0);
        assert_eq!(probes.entries.len(), 1);
        assert_eq!(probes.entries[0].id, Some(1));
        assert_eq!(probes.entries[0].base_url, "http://127.0.0.1:8080");
        assert_eq!(
            probes.entries[0].summary,
            Some(serde_json::json!({"confirmed": 2}))
        );

        let json = serde_json::to_string(&report).expect("serialize final report");
        assert_eq!(
            json,
            serde_json::to_string(&app.report().expect("report again")).expect("serialize")
        );
        // BTreeMap breakdown keys serialize deterministically sorted.
        let split = json
            .split("\"by_drop_reason\":{")
            .nth(1)
            .expect("by_drop_reason in JSON");
        assert!(
            split.find("\"fileMissing\"").expect("fileMissing key")
                < split
                    .find("\"snippetMismatch\"")
                    .expect("snippetMismatch key")
        );
    }
}

#[cfg(test)]
mod probe_tests {
    use super::*;

    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use crate::core::fragment::{
        ParameterDraft, ParameterLocation, PropertyDraft, ResponseDraft, SchemaType,
    };
    use crate::io::probe_runner::{ProbeError, ProbePlan, ProbeRunError, RunOptions};
    use tempfile::tempdir;

    struct TestServer {
        base_url: String,
        recorded: Arc<Mutex<Vec<String>>>,
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl TestServer {
        fn start<F>(handler: F) -> Self
        where
            F: Fn(usize) -> (u16, String) + Send + Sync + 'static,
        {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind test server");
            listener.set_nonblocking(true).expect("nonblocking");
            let port = listener.local_addr().expect("addr").port();
            let recorded = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let recorded_thread = Arc::clone(&recorded);
            let stop_thread = Arc::clone(&stop);
            let handle = thread::spawn(move || {
                let mut count = 0usize;
                while !stop_thread.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                            let request = read_request_line(&mut stream).unwrap_or_default();
                            recorded_thread.lock().unwrap().push(request);
                            let (status, body) = handler(count);
                            count += 1;
                            write_json_response(&mut stream, status, &body);
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(1));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                base_url: format!("http://127.0.0.1:{port}"),
                recorded,
                stop,
                handle: Some(handle),
            }
        }

        fn finish(mut self) -> Vec<String> {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = self.handle.take() {
                handle.join().expect("join server");
            }
            self.recorded.lock().unwrap().clone()
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn read_request_line(stream: &mut TcpStream) -> std::io::Result<String> {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let read = stream.read(&mut chunk)?;
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if buffer.windows(4).any(|window| window == b"\r\n\r\n") || buffer.len() > 16 * 1024 {
                break;
            }
        }
        let text = String::from_utf8_lossy(&buffer);
        Ok(text.lines().next().unwrap_or_default().to_owned())
    }

    fn write_json_response(stream: &mut TcpStream, status: u16, body: &str) {
        let reason = match status {
            200 => "OK",
            404 => "Not Found",
            500 => "Internal Server Error",
            _ => "Status",
        };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
    }

    fn citation() -> Citation {
        Citation {
            file: "src/server.rs".to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: "pub struct RunSummary {".to_owned(),
        }
    }

    fn schema_fragment(properties: &[(&str, SchemaType, bool)]) -> SchemaFragment {
        let mut map = BTreeMap::new();
        for (name, schema_type, required) in properties {
            map.insert(
                (*name).to_owned(),
                PropertyDraft {
                    schema_type: *schema_type,
                    required: *required,
                    citation: citation(),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                },
            );
        }
        SchemaFragment {
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: SourceKind::LlmDraft,
            citation: citation(),
            description: None,
            properties: map,
        }
    }

    fn route_fragment(
        schema_ref: Option<&str>,
        properties: &[(&str, SchemaType, bool)],
    ) -> RouteFragment {
        route_fragment_at(Method::Get, "/api/runs", schema_ref, properties)
    }

    fn route_fragment_at(
        method: Method,
        path: &str,
        schema_ref: Option<&str>,
        properties: &[(&str, SchemaType, bool)],
    ) -> RouteFragment {
        let mut map = BTreeMap::new();
        for (name, schema_type, required) in properties {
            map.insert(
                (*name).to_owned(),
                PropertyDraft {
                    schema_type: *schema_type,
                    required: *required,
                    citation: citation(),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                },
            );
        }
        RouteFragment {
            task_id: format!("route:{} {path}", method.as_str()),
            method,
            path: path.to_owned(),
            transport: Transport::Http,
            operation_citation: citation(),
            handler_citation: citation(),
            summary: None,
            description: None,
            security: None,
            parameters: Vec::new(),
            request_body: None,
            responses: BTreeMap::from([(
                "200".to_owned(),
                ResponseDraft {
                    content_type: Some("application/json".to_owned()),
                    schema_ref: schema_ref.map(str::to_owned),
                    properties: map,
                    headers: BTreeMap::new(),
                    citation: citation(),
                    description: None,
                },
            )]),
        }
    }

    fn kept(pointer: String, kind: ElementKind, evidence: Evidence) -> KeptElementRecord {
        KeptElementRecord {
            pointer,
            element_kind: kind.as_str().to_owned(),
            evidence: evidence.as_str(),
            citation: Some(citation()),
        }
    }

    fn verified_row(
        task_id: &str,
        fragment: &DraftFragment,
        kept_records: Vec<KeptElementRecord>,
    ) -> VerifiedFragment {
        let evidence = FragmentEvidence {
            task_id: task_id.to_owned(),
            kind: fragment.kind().as_str().to_owned(),
            target_key: fragment.target_key(),
            kept: kept_records,
        };
        let count = evidence.kept.len();
        verified_fragment_from_draft(
            fragment,
            serde_json::to_string(&evidence).expect("evidence json"),
            count,
            format_timestamp(1_000),
        )
        .expect("verified fragment")
    }

    fn route_kept_records(route: &RouteFragment, inline_fields: &[&str]) -> Vec<KeptElementRecord> {
        let base = route_pointer(route.method.as_str(), &route.path);
        let mut records = vec![
            kept(base.clone(), ElementKind::Operation, Evidence::Cited),
            kept(
                append_token(&append_token(&base, "responses"), "200"),
                ElementKind::StatusCode,
                Evidence::Cited,
            ),
        ];
        for field in inline_fields {
            records.push(kept(
                append_token(
                    &append_token(
                        &append_token(&append_token(&base, "responses"), "200"),
                        "properties",
                    ),
                    field,
                ),
                ElementKind::ResponseField,
                Evidence::Cited,
            ));
        }
        records
    }

    fn schema_kept_records(schema: &SchemaFragment, fields: &[&str]) -> Vec<KeptElementRecord> {
        let base = schema_pointer(&schema.name);
        let mut records = vec![kept(
            base.clone(),
            ElementKind::RequestField,
            Evidence::Static,
        )];
        for field in fields {
            records.push(kept(
                append_token(&append_token(&base, "properties"), field),
                ElementKind::RequestField,
                Evidence::Static,
            ));
        }
        records
    }

    fn schema_index_entry() -> Vec<SchemaIndexEntry> {
        vec![
            SchemaIndexEntry::new("RunSummary")
                .with_task_id("schema:RunSummary")
                .with_citation(citation())
                .with_source_kind(SourceKind::DeterministicStatic),
        ]
    }

    fn seed_canonical_route(app: &mut App) {
        let input = RouteTaskInput::new(
            Method::Get,
            "/api/runs",
            Transport::Http,
            DiscoverySource::AdapterStatic,
            citation(),
            Some(citation()),
        )
        .with_nearby_schema_span("RunSummary", citation());
        let task = build_route_task(&input, &schema_index_entry()).expect("route task");
        app.store_mut()
            .expect("store")
            .enqueue_task(&task)
            .expect("enqueue route task");
    }

    fn seed_canonical_schema(app: &mut App) {
        let input = SchemaTaskInput::new("RunSummary", SourceKind::LlmDraft, citation())
            .with_property_span("id", citation());
        let task = build_schema_task(&input, &schema_index_entry()).expect("schema task");
        app.store_mut()
            .expect("store")
            .enqueue_task(&task)
            .expect("enqueue schema task");
    }

    fn seed_row(app: &mut App, row: VerifiedFragment) {
        app.store_mut()
            .expect("store")
            .upsert_verified_fragment(&row)
            .expect("upsert fragment");
    }

    fn write_plan(repo: &Path, name: &str, toml: &str) {
        fs::write(repo.join(name), toml).expect("write plan");
    }

    fn single_step_plan(base_url: &str) -> String {
        format!(
            "base_url = \"{base_url}\"\n[[steps]]\nname = \"get-run\"\nmethod = \"GET\"\npath = \"/api/runs\"\n"
        )
    }

    #[test]
    fn probe_upgrades_route_and_shared_schema_evidence_across_runs() {
        let dir = tempdir().expect("tempdir");
        let server = TestServer::start(|_| (200, r#"{"id":"run-1"}"#.to_owned()));
        write_plan(
            dir.path(),
            "nasca.probe.toml",
            &single_step_plan(&server.base_url),
        );
        let mut app = App::init(dir.path()).expect("init");
        seed_canonical_route(&mut app);
        seed_canonical_schema(&mut app);

        let schema = schema_fragment(&[("id", SchemaType::String, true)]);
        let route = route_fragment(Some("RunSummary"), &[]);
        let schema_draft = DraftFragment::Schema(schema.clone());
        let route_draft = DraftFragment::Route(Box::new(route.clone()));
        seed_row(
            &mut app,
            verified_row(
                "schema:RunSummary",
                &schema_draft,
                schema_kept_records(&schema, &["id"]),
            ),
        );
        seed_row(
            &mut app,
            verified_row(
                "route:GET /api/runs",
                &route_draft,
                route_kept_records(&route, &[]),
            ),
        );

        let first = app
            .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
            .expect("first probe");
        assert_eq!(first.probe_run_id, 1);
        assert_eq!(first.base_url, server.base_url);
        assert_eq!(first.steps.len(), 1);
        assert_eq!(first.steps[0].status, Some(200));
        assert!(first.steps[0].status_matched);
        assert_eq!(first.confirmed, 2);
        assert_eq!(first.mismatched, 0);
        assert_eq!(first.skipped, 0);
        assert_eq!(first.updates_applied, 2);
        assert_eq!(first.updates_skipped, 0);
        assert_eq!(first.requeues_enqueued, 0);

        let runs = app.store().expect("store").list_probe_runs().expect("runs");
        assert_eq!(runs.len(), 1);
        let summary_json = runs[0].summary_json.as_deref().expect("summary");
        assert!(runs[0].started_at.ends_with('Z'));
        assert!(runs[0].finished_at.is_some());
        assert!(!summary_json.contains("run-1"), "{summary_json}");
        assert!(summary_json.contains("get-run"), "{summary_json}");
        assert!(
            summary_json.contains("\"auth_configured\":false"),
            "{summary_json}"
        );

        let route_row = app
            .store()
            .expect("store")
            .get_verified_fragment("route:GET /api/runs")
            .expect("row")
            .expect("exists");
        let route_evidence: FragmentEvidence =
            serde_json::from_str(&route_row.evidence_json).expect("evidence");
        let status_pointer = append_token(
            &append_token(&route_pointer("GET", "/api/runs"), "responses"),
            "200",
        );
        let status_record = route_evidence
            .kept
            .iter()
            .find(|record| record.pointer == status_pointer)
            .expect("status record");
        assert_eq!(status_record.evidence, "observed:1");
        assert_eq!(status_record.element_kind, "statusCode");
        assert_eq!(status_record.citation, Some(citation()));
        assert_eq!(
            route_evidence
                .kept
                .iter()
                .map(|r| r.pointer.clone())
                .collect::<Vec<_>>(),
            vec![route_pointer("GET", "/api/runs"), status_pointer.clone()]
        );

        let schema_row = app
            .store()
            .expect("store")
            .get_verified_fragment("schema:RunSummary")
            .expect("row")
            .expect("exists");
        let schema_evidence: FragmentEvidence =
            serde_json::from_str(&schema_row.evidence_json).expect("evidence");
        let id_pointer = append_token(
            &append_token(&schema_pointer("RunSummary"), "properties"),
            "id",
        );
        let id_record = schema_evidence
            .kept
            .iter()
            .find(|record| record.pointer == id_pointer)
            .expect("id record");
        assert_eq!(id_record.evidence, "observed:1");
        assert_eq!(id_record.element_kind, "requestField");
        assert_eq!(id_record.citation, Some(citation()));

        let second = app
            .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
            .expect("second probe");
        assert_eq!(second.probe_run_id, 2);
        assert_eq!(second.confirmed, 2);
        assert_eq!(second.updates_applied, 2);
        assert_eq!(
            app.store()
                .expect("store")
                .list_probe_runs()
                .expect("runs")
                .len(),
            2
        );

        let route_row = app
            .store()
            .expect("store")
            .get_verified_fragment("route:GET /api/runs")
            .expect("row")
            .expect("exists");
        let route_evidence: FragmentEvidence =
            serde_json::from_str(&route_row.evidence_json).expect("evidence");
        assert_eq!(
            route_evidence
                .kept
                .iter()
                .find(|record| record.pointer == status_pointer)
                .expect("status")
                .evidence,
            "observed:2"
        );
        let schema_row = app
            .store()
            .expect("store")
            .get_verified_fragment("schema:RunSummary")
            .expect("row")
            .expect("exists");
        let schema_evidence: FragmentEvidence =
            serde_json::from_str(&schema_row.evidence_json).expect("evidence");
        assert_eq!(
            schema_evidence
                .kept
                .iter()
                .find(|record| record.pointer == id_pointer)
                .expect("id")
                .evidence,
            "observed:2"
        );

        let requests = server.finish();
        assert_eq!(
            requests,
            vec!["GET /api/runs HTTP/1.1", "GET /api/runs HTTP/1.1"]
        );
    }

    #[test]
    fn probe_refuses_remote_without_both_flags_and_records_preflight_failure() {
        let dir = tempdir().expect("tempdir");
        let mut app = App::init(dir.path()).expect("init");
        write_plan(
            dir.path(),
            "nasca.probe.toml",
            "base_url = \"http://example.com:8080\"\n[[steps]]\nname = \"get\"\nmethod = \"GET\"\npath = \"/\"\n",
        );

        let err = app
            .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
            .expect_err("remote must be refused");
        match err {
            AppError::Probe(ProbeError::RemoteNotAllowed { host }) => {
                assert_eq!(host, "example.com");
            }
            other => panic!("expected RemoteNotAllowed, got {other:?}"),
        }
        assert!(
            app.store()
                .expect("store")
                .list_probe_runs()
                .expect("runs")
                .is_empty(),
            "refused remote plan must not persist a probe run"
        );

        let allow_only = ProbeOptions {
            run: RunOptions::default(),
            policy: BaseUrlPolicy::new(true, false),
        };
        let err = app
            .probe(Path::new("nasca.probe.toml"), &allow_only)
            .expect_err("remote without confirmation");
        assert!(matches!(
            err,
            AppError::Probe(ProbeError::RemoteConfirmationRequired { .. })
        ));
        assert!(
            app.store()
                .expect("store")
                .list_probe_runs()
                .expect("runs")
                .is_empty()
        );

        // A loaded plan is rechecked against the caller's policy too.
        let loaded = ProbePlan::from_toml_str_with_policy(
            "base_url = \"http://example.com:8080\"\n[[steps]]\nname = \"get\"\nmethod = \"GET\"\npath = \"/\"\n",
            BaseUrlPolicy::new(true, true),
        )
        .expect("remote plan under permissive policy");
        let err = app
            .probe(&loaded, &ProbeOptions::default())
            .expect_err("options policy still refuses remote");
        assert!(matches!(
            err,
            AppError::Probe(ProbeError::RemoteNotAllowed { .. })
        ));
        assert!(
            app.store()
                .expect("store")
                .list_probe_runs()
                .expect("runs")
                .is_empty()
        );

        // Preflight failure after plan acceptance still persists a run row.
        let auth_plan = ProbePlan::from_toml_str_with_policy(
            "base_url = \"http://127.0.0.1:9\"\n[auth]\nheader = \"Authorization\"\nvalue = \"Bearer ${NASCA_TEST_MISSING_TOKEN}\"\n[[steps]]\nname = \"get\"\nmethod = \"GET\"\npath = \"/\"\n",
            BaseUrlPolicy::LOCAL_ONLY,
        )
        .expect("local auth plan");
        let err = app
            .probe_plan_with_env(&auth_plan, &ProbeOptions::default(), &|_| None)
            .expect_err("missing env");
        match err {
            AppError::ProbeRun(ProbeRunError::MissingEnvVar { var }) => {
                assert_eq!(var, "NASCA_TEST_MISSING_TOKEN");
            }
            other => panic!("expected MissingEnvVar, got {other:?}"),
        }
        let runs = app.store().expect("store").list_probe_runs().expect("runs");
        assert_eq!(runs.len(), 1);
        assert!(runs[0].finished_at.is_some());
        let summary = runs[0].summary_json.as_deref().expect("failure summary");
        assert!(summary.contains("missing_env_var"), "{summary}");
        assert!(summary.contains("NASCA_TEST_MISSING_TOKEN"), "{summary}");
        assert!(!summary.contains("Bearer "), "{summary}");
    }

    #[test]
    fn probe_mismatch_collisions_enqueue_one_requeue_with_first_payload_and_sanitized_body() {
        let dir = tempdir().expect("tempdir");
        let server = TestServer::start(|_| {
            (
                200,
                r#"{"alpha":"wrong","beta":42,"token":"supersecret-value"}"#.to_owned(),
            )
        });
        write_plan(
            dir.path(),
            "nasca.probe.toml",
            &single_step_plan(&server.base_url),
        );
        let mut app = App::init(dir.path()).expect("init");
        seed_canonical_route(&mut app);

        let route = route_fragment(
            None,
            &[
                ("alpha", SchemaType::Integer, true),
                ("beta", SchemaType::String, true),
            ],
        );
        let route_draft = DraftFragment::Route(Box::new(route.clone()));
        seed_row(
            &mut app,
            verified_row(
                "route:GET /api/runs",
                &route_draft,
                route_kept_records(&route, &["alpha", "beta"]),
            ),
        );

        let result = app
            .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
            .expect("probe completes despite mismatches");
        assert_eq!(result.mismatched, 3);
        assert_eq!(result.confirmed, 1);
        assert_eq!(result.updates_applied, 1);
        assert_eq!(result.requeues_enqueued, 1);

        let tasks = app
            .store()
            .expect("store")
            .list_tasks(Some(TaskKind::Requeue), None)
            .expect("requeues");
        assert_eq!(tasks.len(), 1);
        let task = &tasks[0];
        assert_eq!(task.id, "requeue:GET /api/runs");
        assert_eq!(task.kind, TaskKind::Requeue);
        assert_eq!(task.target_key, "GET /api/runs");
        assert_eq!(task.status, TaskStatus::Pending);
        assert_eq!(task.discovery_source.as_deref(), Some("adapter_static"));
        assert_eq!(task.transport.as_deref(), Some("http"));

        let payload = match TaskPayload::from_json(task.payload_json.as_deref().expect("payload"))
            .expect("parse payload")
        {
            TaskPayload::Requeue(payload) => payload,
            other => panic!("expected requeue payload, got {other:?}"),
        };
        let base = route_pointer("GET", "/api/runs");
        let alpha_pointer = append_token(
            &append_token(
                &append_token(&append_token(&base, "responses"), "200"),
                "properties",
            ),
            "alpha",
        );
        assert_eq!(payload.task_id, "requeue:GET /api/runs");
        assert_eq!(payload.target_key, "GET /api/runs");
        assert_eq!(payload.reason, "typeMismatch");
        assert_eq!(payload.pointer.as_deref(), Some(alpha_pointer.as_str()));
        assert_eq!(payload.element_kind.as_deref(), Some("responseField"));
        assert_eq!(payload.expected.as_deref(), Some("int"));
        assert_eq!(payload.observed.as_deref(), Some("string"));
        assert_eq!(payload.http_status, Some(200));
        let response_json = payload.response_json.as_deref().expect("response json");
        assert!(response_json.contains("[redacted]"), "{response_json}");
        assert!(
            !response_json.contains("supersecret-value"),
            "{response_json}"
        );
        assert_eq!(
            payload.canonical_task_id.as_deref(),
            Some("route:GET /api/runs")
        );
        assert_eq!(payload.canonical_kind.as_deref(), Some("route"));
        assert!(payload.source_kind.is_none());
        assert!(payload.source_spans.route_span.is_some());
        assert!(payload.source_spans.handler_span.is_some());
        assert_eq!(payload.schema_index.len(), 1);
        assert_eq!(payload.schema_index[0].name, "RunSummary");

        let route_row = app
            .store()
            .expect("store")
            .get_verified_fragment("route:GET /api/runs")
            .expect("row")
            .expect("exists");
        let route_evidence: FragmentEvidence =
            serde_json::from_str(&route_row.evidence_json).expect("evidence");
        let status_pointer = append_token(&append_token(&base, "responses"), "200");
        assert_eq!(
            route_evidence
                .kept
                .iter()
                .find(|record| record.pointer == status_pointer)
                .expect("status")
                .evidence,
            "observed:1"
        );
        for record in &route_evidence.kept {
            if record.pointer.contains("/properties/") {
                assert_eq!(record.evidence, "cited");
            }
        }
        let run_summary = app.store().expect("store").list_probe_runs().expect("runs")[0]
            .summary_json
            .clone()
            .expect("summary");
        assert!(!run_summary.contains("supersecret-value"), "{run_summary}");
        let _ = server.finish();
    }

    #[test]
    fn probe_dropped_schema_property_is_pruned_and_requeue_carries_schema_source_kind() {
        let dir = tempdir().expect("tempdir");
        let server = TestServer::start(|_| (200, r#"{"id":"ok","ghost":5}"#.to_owned()));
        write_plan(
            dir.path(),
            "nasca.probe.toml",
            &single_step_plan(&server.base_url),
        );
        let mut app = App::init(dir.path()).expect("init");
        seed_canonical_schema(&mut app);

        let schema = schema_fragment(&[
            ("id", SchemaType::String, true),
            ("ghost", SchemaType::Integer, true),
        ]);
        // `ghost` is present in the stored draft but NOT in kept evidence:
        // assembly/probing must prune it, never upgrade it.
        let schema_draft = DraftFragment::Schema(schema.clone());
        seed_row(
            &mut app,
            verified_row(
                "schema:RunSummary",
                &schema_draft,
                schema_kept_records(&schema, &["id"]),
            ),
        );
        let route = route_fragment(Some("RunSummary"), &[]);
        let route_draft = DraftFragment::Route(Box::new(route.clone()));
        seed_row(
            &mut app,
            verified_row(
                "route:GET /api/runs",
                &route_draft,
                route_kept_records(&route, &[]),
            ),
        );

        let result = app
            .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
            .expect("probe");
        assert_eq!(result.confirmed, 2);
        assert_eq!(result.mismatched, 1);
        assert_eq!(result.updates_applied, 2);
        assert_eq!(result.updates_skipped, 0);
        assert_eq!(result.requeues_enqueued, 1);

        let schema_row = app
            .store()
            .expect("store")
            .get_verified_fragment("schema:RunSummary")
            .expect("row")
            .expect("exists");
        let schema_evidence: FragmentEvidence =
            serde_json::from_str(&schema_row.evidence_json).expect("evidence");
        let base = schema_pointer("RunSummary");
        let ghost_pointer = append_token(&append_token(&base, "properties"), "ghost");
        assert!(
            schema_evidence
                .kept
                .iter()
                .all(|record| record.pointer != ghost_pointer),
            "dropped pointer must never be appended"
        );
        assert_eq!(schema_evidence.kept.len(), 2);
        let id_pointer = append_token(&append_token(&base, "properties"), "id");
        assert_eq!(
            schema_evidence
                .kept
                .iter()
                .find(|record| record.pointer == id_pointer)
                .expect("id")
                .evidence,
            "observed:1"
        );

        let task = app
            .store()
            .expect("store")
            .get_task("requeue:RunSummary")
            .expect("get task")
            .expect("requeue exists");
        assert_eq!(task.status, TaskStatus::Pending);
        let payload = match TaskPayload::from_json(task.payload_json.as_deref().expect("payload"))
            .expect("parse payload")
        {
            TaskPayload::Requeue(payload) => payload,
            other => panic!("expected requeue payload, got {other:?}"),
        };
        assert_eq!(payload.reason, "undocumentedField");
        assert_eq!(payload.pointer.as_deref(), Some(ghost_pointer.as_str()));
        assert_eq!(
            payload.canonical_task_id.as_deref(),
            Some("schema:RunSummary")
        );
        assert_eq!(payload.canonical_kind.as_deref(), Some("schema"));
        assert_eq!(payload.source_kind, Some(SourceKind::LlmDraft));
        assert!(payload.source_spans.declaration_span.is_some());
        assert_eq!(payload.schema_index.len(), 1);
        let _ = server.finish();
    }

    #[test]
    fn probe_update_skips_missing_row_and_pointer_without_appending() {
        let dir = tempdir().expect("tempdir");
        let mut app = App::init(dir.path()).expect("init");
        let route = route_fragment(None, &[]);
        let route_draft = DraftFragment::Route(Box::new(route.clone()));
        let row = verified_row(
            "route:GET /api/runs",
            &route_draft,
            route_kept_records(&route, &[]),
        );
        let original_evidence = row.evidence_json.clone();
        seed_row(&mut app, row);

        let updates = vec![
            EvidenceUpdate {
                task_id: "route:GET /api/runs".to_owned(),
                pointer: "/paths/GET ~1api~1runs/responses/200/properties/missing".to_owned(),
                element_kind: "responseField".to_owned(),
                evidence: "observed:1".to_owned(),
                citation: Some(citation()),
            },
            EvidenceUpdate {
                task_id: "route:missing".to_owned(),
                pointer: "/paths/GET ~1missing".to_owned(),
                element_kind: "operation".to_owned(),
                evidence: "observed:1".to_owned(),
                citation: None,
            },
        ];

        let mut evidence = FragmentEvidence {
            task_id: "route:GET /api/runs".to_owned(),
            kind: "route".to_owned(),
            target_key: "GET /api/runs".to_owned(),
            kept: route_kept_records(&route, &[]),
        };
        let before = evidence.clone();
        assert!(!apply_evidence_update(&mut evidence, &updates[0]));
        assert_eq!(evidence, before);

        let (applied, skipped) = app
            .store_mut()
            .expect("store")
            .with_transaction(|tx| apply_probe_updates_tx(tx, &updates, "2026-01-01T00:00:00Z"))
            .expect("apply updates");
        assert_eq!((applied, skipped), (0, 2));
        let stored = app
            .store()
            .expect("store")
            .get_verified_fragment("route:GET /api/runs")
            .expect("row")
            .expect("exists");
        assert_eq!(stored.evidence_json, original_evidence);
    }

    #[test]
    fn probe_matches_each_step_to_its_own_route_and_skips_unmatched() {
        let dir = tempdir().expect("tempdir");
        let server = TestServer::start(|index| match index {
            0 => (200, r#"{"id":"run-ok"}"#.to_owned()),
            1 => (500, r#"{"error":"boom"}"#.to_owned()),
            _ => (200, r#"{"id":"ignored"}"#.to_owned()),
        });
        write_plan(
            dir.path(),
            "nasca.probe.toml",
            &format!(
                "base_url = \"{}\"\n\
                 [[steps]]\nname = \"get-run\"\nmethod = \"GET\"\npath = \"/api/runs\"\n\
                 [[steps]]\nname = \"get-thing\"\nmethod = \"GET\"\npath = \"/api/things\"\n\
                 [[steps]]\nname = \"get-missing\"\nmethod = \"GET\"\npath = \"/api/missing\"\n",
                server.base_url
            ),
        );
        let mut app = App::init(dir.path()).expect("init");

        let route_a = route_fragment(None, &[("id", SchemaType::String, true)]);
        let route_a_draft = DraftFragment::Route(Box::new(route_a.clone()));
        seed_row(
            &mut app,
            verified_row(
                "route:GET /api/runs",
                &route_a_draft,
                route_kept_records(&route_a, &["id"]),
            ),
        );
        let route_b = route_fragment_at(Method::Get, "/api/things", None, &[]);
        let route_b_draft = DraftFragment::Route(Box::new(route_b.clone()));
        seed_row(
            &mut app,
            verified_row(
                "route:GET /api/things",
                &route_b_draft,
                route_kept_records(&route_b, &[]),
            ),
        );

        let result = app
            .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
            .expect("probe");
        assert_eq!(result.steps.len(), 3);
        assert_eq!(result.confirmed, 2);
        assert_eq!(result.mismatched, 1);
        assert_eq!(result.skipped, 1);
        assert_eq!(result.updates_applied, 2);
        assert_eq!(result.updates_skipped, 0);
        assert_eq!(result.requeues_enqueued, 1);

        let base_a = route_pointer("GET", "/api/runs");
        let status_a = append_token(&append_token(&base_a, "responses"), "200");
        let id_a = append_token(&append_token(&status_a, "properties"), "id");
        let row_a = app
            .store()
            .expect("store")
            .get_verified_fragment("route:GET /api/runs")
            .expect("row")
            .expect("exists");
        let evidence_a: FragmentEvidence =
            serde_json::from_str(&row_a.evidence_json).expect("evidence a");
        assert_eq!(
            evidence_a
                .kept
                .iter()
                .find(|record| record.pointer == status_a)
                .expect("status a")
                .evidence,
            "observed:1"
        );
        assert_eq!(
            evidence_a
                .kept
                .iter()
                .find(|record| record.pointer == id_a)
                .expect("id a")
                .evidence,
            "observed:1"
        );

        let row_b = app
            .store()
            .expect("store")
            .get_verified_fragment("route:GET /api/things")
            .expect("row")
            .expect("exists");
        let evidence_b: FragmentEvidence =
            serde_json::from_str(&row_b.evidence_json).expect("evidence b");
        assert!(
            evidence_b
                .kept
                .iter()
                .all(|record| record.evidence == "cited"),
            "route B must not be upgraded by route A's matching step"
        );

        let task = app
            .store()
            .expect("store")
            .get_task("requeue:GET /api/things")
            .expect("get task")
            .expect("route B requeue exists");
        assert_eq!(task.status, TaskStatus::Pending);
        let payload = match TaskPayload::from_json(task.payload_json.as_deref().expect("payload"))
            .expect("parse payload")
        {
            TaskPayload::Requeue(payload) => payload,
            other => panic!("expected requeue payload, got {other:?}"),
        };
        assert_eq!(
            payload.canonical_task_id.as_deref(),
            Some("route:GET /api/things")
        );

        let requests = server.finish();
        assert_eq!(
            requests,
            vec![
                "GET /api/runs HTTP/1.1",
                "GET /api/things HTTP/1.1",
                "GET /api/missing HTTP/1.1",
            ]
        );
    }

    #[test]
    fn probe_reconciles_against_evidence_committed_during_http_run() {
        let dir = tempdir().expect("tempdir");
        let repo_path = dir.path().to_path_buf();
        let server = TestServer::start(move |_| {
            let mut store =
                Store::open_workspace(&repo_path).expect("open second store connection");
            let mut row = store
                .get_verified_fragment("route:GET /api/runs")
                .expect("get fragment")
                .expect("fragment exists");
            let mut evidence: FragmentEvidence =
                serde_json::from_str(&row.evidence_json).expect("evidence");
            let status = append_token(
                &append_token(&route_pointer("GET", "/api/runs"), "responses"),
                "200",
            );
            for record in &mut evidence.kept {
                if record.pointer == status {
                    record.evidence = "observed:1".to_owned();
                }
            }
            row.evidence_json = serde_json::to_string(&evidence).expect("serialize evidence");
            store
                .upsert_verified_fragment(&row)
                .expect("commit concurrent evidence bump");
            (200, r#"{"id":"run-ok"}"#.to_owned())
        });
        write_plan(
            dir.path(),
            "nasca.probe.toml",
            &single_step_plan(&server.base_url),
        );
        let mut app = App::init(dir.path()).expect("init");
        let route = route_fragment(None, &[("id", SchemaType::String, true)]);
        let route_draft = DraftFragment::Route(Box::new(route.clone()));
        seed_row(
            &mut app,
            verified_row(
                "route:GET /api/runs",
                &route_draft,
                route_kept_records(&route, &["id"]),
            ),
        );

        let result = app
            .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
            .expect("probe");
        assert_eq!(result.confirmed, 2);
        assert_eq!(result.mismatched, 0);
        assert_eq!(result.updates_applied, 2);

        let base = route_pointer("GET", "/api/runs");
        let status_pointer = append_token(&append_token(&base, "responses"), "200");
        let id_pointer = append_token(&append_token(&status_pointer, "properties"), "id");
        let row = app
            .store()
            .expect("store")
            .get_verified_fragment("route:GET /api/runs")
            .expect("row")
            .expect("exists");
        let evidence: FragmentEvidence =
            serde_json::from_str(&row.evidence_json).expect("evidence");
        assert_eq!(
            evidence
                .kept
                .iter()
                .find(|record| record.pointer == status_pointer)
                .expect("status")
                .evidence,
            "observed:2",
            "stale pre-HTTP snapshot must not overwrite the concurrent observed:1 bump"
        );
        assert_eq!(
            evidence
                .kept
                .iter()
                .find(|record| record.pointer == id_pointer)
                .expect("id")
                .evidence,
            "observed:1"
        );
        let _ = server.finish();
    }

    #[test]
    fn probe_rerun_reopens_done_requeue_task_with_new_payload() {
        let dir = tempdir().expect("tempdir");
        let server = TestServer::start(|index| match index {
            0 => (200, r#"{"alpha":"wrong"}"#.to_owned()),
            _ => (200, r#"{"alpha":true}"#.to_owned()),
        });
        write_plan(
            dir.path(),
            "nasca.probe.toml",
            &single_step_plan(&server.base_url),
        );
        let mut app = App::init(dir.path()).expect("init");
        let route = route_fragment(None, &[("alpha", SchemaType::Integer, true)]);
        let route_draft = DraftFragment::Route(Box::new(route.clone()));
        seed_row(
            &mut app,
            verified_row(
                "route:GET /api/runs",
                &route_draft,
                route_kept_records(&route, &["alpha"]),
            ),
        );

        let first = app
            .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
            .expect("first probe");
        assert_eq!(first.requeues_enqueued, 1);
        let task = app
            .store()
            .expect("store")
            .get_task("requeue:GET /api/runs")
            .expect("get task")
            .expect("requeue exists");
        assert_eq!(task.status, TaskStatus::Pending);
        let first_payload =
            match TaskPayload::from_json(task.payload_json.as_deref().expect("payload"))
                .expect("parse payload")
            {
                TaskPayload::Requeue(payload) => payload,
                other => panic!("expected requeue payload, got {other:?}"),
            };
        assert_eq!(first_payload.observed.as_deref(), Some("string"));

        let batch = app
            .store_mut()
            .expect("store")
            .claim_batch_at(Some(TaskKind::Requeue), 1, 300, 1_000)
            .expect("claim requeue");
        assert_eq!(batch.tasks.len(), 1);
        assert_eq!(batch.tasks[0].id, "requeue:GET /api/runs");
        assert!(
            app.store_mut()
                .expect("store")
                .mark_done_for_claim("requeue:GET /api/runs", &batch.claim_id)
                .expect("mark done")
        );
        let done = app
            .store()
            .expect("store")
            .get_task("requeue:GET /api/runs")
            .expect("get task")
            .expect("requeue exists");
        assert_eq!(done.status, TaskStatus::Done);

        let second = app
            .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
            .expect("second probe");
        assert_eq!(second.requeues_enqueued, 1);
        let reopened = app
            .store()
            .expect("store")
            .get_task("requeue:GET /api/runs")
            .expect("get task")
            .expect("requeue exists");
        assert_eq!(reopened.status, TaskStatus::Pending);
        assert_eq!(reopened.claim_id, None);
        assert_eq!(reopened.claimed_at, None);
        let second_payload =
            match TaskPayload::from_json(reopened.payload_json.as_deref().expect("payload"))
                .expect("parse payload")
            {
                TaskPayload::Requeue(payload) => payload,
                other => panic!("expected requeue payload, got {other:?}"),
            };
        assert_eq!(second_payload.reason, "typeMismatch");
        assert_eq!(second_payload.observed.as_deref(), Some("bool"));
        let _ = server.finish();
    }

    #[test]
    fn probe_rejects_malformed_stored_fragment_before_http() {
        let dir = tempdir().expect("tempdir");
        let server = TestServer::start(|_| (200, r#"{"id":"run-ok"}"#.to_owned()));
        write_plan(
            dir.path(),
            "nasca.probe.toml",
            &single_step_plan(&server.base_url),
        );
        let mut app = App::init(dir.path()).expect("init");
        let route = route_fragment(None, &[]);
        let route_draft = DraftFragment::Route(Box::new(route.clone()));
        let mut row = verified_row(
            "route:GET /api/runs",
            &route_draft,
            route_kept_records(&route, &[]),
        );
        row.fragment_json = "{not valid json".to_owned();
        seed_row(&mut app, row);

        let err = app
            .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
            .expect_err("malformed stored fragment must fail");
        match err {
            AppError::InvalidStoredFragment { task_id, .. } => {
                assert_eq!(task_id, "route:GET /api/runs");
            }
            other => panic!("expected InvalidStoredFragment, got {other:?}"),
        }
        assert!(
            server.finish().is_empty(),
            "malformed stored fragment must fail before any HTTP request"
        );
        assert!(
            app.store()
                .expect("store")
                .list_probe_runs()
                .expect("runs")
                .is_empty(),
            "malformed stored fragment must not persist a probe run"
        );
    }

    #[test]
    fn probe_fixture_remaps_parameter_evidence_and_unmaps_writes() {
        let dir = tempdir().expect("tempdir");
        let mut app = App::init(dir.path()).expect("init");
        let mut route = route_fragment(None, &[]);
        route.parameters = vec![
            ParameterDraft {
                name: "dropped".to_owned(),
                location: ParameterLocation::Query,
                required: false,
                schema_type: SchemaType::Integer,
                citation: citation(),
                description: None,
            },
            ParameterDraft {
                name: "kept".to_owned(),
                location: ParameterLocation::Query,
                required: false,
                schema_type: SchemaType::Integer,
                citation: citation(),
                description: Some("Kept parameter.".to_owned()),
            },
        ];
        let base = route_pointer("GET", "/api/runs");
        let old_p1 = append_token(&append_token(&base, "parameters"), "1");
        let old_p1_desc = append_token(&old_p1, "description");
        let mut records = route_kept_records(&route, &[]);
        records.push(kept(
            old_p1.clone(),
            ElementKind::Param,
            Evidence::Observed(1),
        ));
        records.push(kept(
            old_p1_desc.clone(),
            ElementKind::Description,
            Evidence::Inferred,
        ));
        let route_draft = DraftFragment::Route(Box::new(route.clone()));
        let row = verified_row("route:GET /api/runs", &route_draft, records);

        let fixture = build_probe_fixture(std::slice::from_ref(&row)).expect("fixture");
        assert_eq!(fixture.routes.len(), 1);
        assert_eq!(fixture.routes[0].1.parameters.len(), 1);
        assert_eq!(fixture.routes[0].1.parameters[0].name, "kept");
        let new_p0 = append_token(&append_token(&base, "parameters"), "0");
        let new_p0_desc = append_token(&new_p0, "description");
        assert_eq!(fixture.existing.get(&new_p0), Some(&Evidence::Observed(1)));
        assert_eq!(
            fixture.existing.get(&new_p0_desc),
            Some(&Evidence::Inferred)
        );
        assert!(!fixture.existing.contains_key(&old_p1));
        assert!(!fixture.existing.contains_key(&old_p1_desc));

        seed_row(&mut app, row);
        let updates = vec![EvidenceUpdate {
            task_id: "route:GET /api/runs".to_owned(),
            pointer: new_p0.clone(),
            element_kind: "param".to_owned(),
            evidence: "observed:2".to_owned(),
            citation: Some(citation()),
        }];
        let (applied, skipped) = app
            .store_mut()
            .expect("store")
            .with_transaction(|tx| apply_probe_updates_tx(tx, &updates, "2026-01-01T00:00:00Z"))
            .expect("apply updates");
        assert_eq!((applied, skipped), (1, 0));
        let stored = app
            .store()
            .expect("store")
            .get_verified_fragment("route:GET /api/runs")
            .expect("row")
            .expect("exists");
        let evidence: FragmentEvidence =
            serde_json::from_str(&stored.evidence_json).expect("evidence");
        assert_eq!(
            evidence
                .kept
                .iter()
                .find(|record| record.pointer == old_p1)
                .expect("original parameter 1 record")
                .evidence,
            "observed:2"
        );
        assert!(
            evidence.kept.iter().all(|record| record.pointer != new_p0),
            "compacted pointer must be unmapped back to the stored index"
        );
    }
}

#[cfg(test)]
mod vimanam_check_tests {
    use super::*;

    use crate::io::vimanam::{
        FINDING_MISSING_OPERATION_DESCRIPTION, FINDING_MISSING_RESPONSE_SCHEMA,
        FINDING_UNRESOLVED_REF, FINDING_UNUSED_COMPONENT_SCHEMA, VimanamError, VimanamOptions,
    };
    #[cfg(unix)]
    use std::fs;
    use tempfile::tempdir;

    const STUB_SURFACE: &str = r##"{
      "schema_version": 2,
      "generator": { "name": "vimanam", "version": "2.7.0" },
      "file_sha256": "stub-sha-256",
      "contract": {
        "format": "openapi",
        "title": "Stub",
        "version": "1.0.0",
        "entities": [
          {
            "id": "op",
            "kind": "operation",
            "name": "/api/runs",
            "parent": null,
            "services": [],
            "native": { "format": "openapi", "method": "GET", "path": "/api/runs" },
            "attributes": { "summary": null, "description": "  " },
            "references": []
          },
          {
            "id": "r201",
            "kind": "result",
            "name": "201",
            "parent": "op",
            "services": [],
            "native": { "format": "openapi", "method": "GET", "path": "/api/runs", "status": "201" },
            "attributes": null,
            "references": []
          },
          {
            "id": "r404",
            "kind": "result",
            "name": "404",
            "parent": "op",
            "services": [],
            "native": { "format": "openapi", "method": "GET", "path": "/api/runs", "status": "404" },
            "attributes": { "$ref": "#/components/schemas/Missing" },
            "references": ["missing_entity_id"]
          },
          {
            "id": "type_unused",
            "kind": "type",
            "name": "Unused",
            "parent": null,
            "services": [],
            "native": { "format": "openapi", "pointer": "/types/Unused" },
            "attributes": { "type": "object" },
            "references": []
          },
          {
            "id": "type_other",
            "kind": "type",
            "name": "UnusedOther",
            "parent": null,
            "services": [],
            "native": { "format": "openapi", "pointer": "/types/UnusedOther" },
            "attributes": { "type": "object" },
            "references": []
          }
        ]
      }
    }"##;

    #[cfg(unix)]
    fn write_stub(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write stub");
        let mut permissions = fs::metadata(&path).expect("metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).expect("chmod stub");
        path
    }

    #[cfg(unix)]
    fn success_stub(dir: &Path) -> PathBuf {
        let body = format!(
            r#"if [ "$1" = "--version" ]; then
  echo "vimanam 2.7.0"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  echo "Usage: vimanam surface <FILE>"
  exit 0
fi
if [ "$1" = "surface" ]; then
  cat <<'JSON'
{STUB_SURFACE}
JSON
  exit 0
fi
exit 2"#
        );
        write_stub(dir, "vimanam-success", &body)
    }

    #[cfg(unix)]
    fn seed_canonical_schema(app: &mut App, name: &str) {
        let citation = Citation {
            file: "src/domain.rs".to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: "pub struct Unused {}".to_owned(),
        };
        let payload = SchemaTaskPayload {
            task_id: format!("schema:{name}"),
            schema_name: name.to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            discovery_source: DiscoverySource::AdapterStatic,
            source_spans: TaskSourceSpans::for_schema(citation, BTreeMap::new()),
            schema_index: Vec::new(),
        };
        let mut task = Task::pending(format!("schema:{name}"), TaskKind::Schema, name);
        task.discovery_source = Some("adapter_static".to_owned());
        task.payload_json = Some(TaskPayload::Schema(payload).to_json().expect("payload"));
        app.store_mut()
            .expect("store")
            .enqueue_task(&task)
            .expect("enqueue canonical schema task");
    }

    #[cfg(unix)]
    #[test]
    fn check_success_assembles_on_demand_derives_findings_and_enqueues_grouped_requeues() {
        let dir = tempdir().expect("tempdir");
        let repo = dir.path();
        let stub = success_stub(repo);
        let mut app = App::init(repo).expect("init");
        seed_canonical_schema(&mut app, "Unused");
        assert!(!repo.join(OPENAPI_FILENAME).exists());

        let options = VimanamOptions::default().with_binary(&stub);
        let result = app.check(&options).expect("check succeeds");

        assert!(repo.join(OPENAPI_FILENAME).is_file());
        assert!(repo.join(EVIDENCE_FILENAME).is_file());
        assert_eq!(result.status, CheckStatus::Ready);
        assert_eq!(result.version.as_deref(), Some("2.7.0"));
        assert_eq!(
            result.spec_path,
            fs::canonicalize(repo).unwrap().join(OPENAPI_FILENAME)
        );
        assert_eq!(result.file_sha256.as_deref(), Some("stub-sha-256"));
        assert_eq!(result.requeues_enqueued, 3);

        let route_base = route_pointer("GET", "/api/runs");
        let kinds: Vec<&str> = result.findings.iter().map(|f| f.kind.as_str()).collect();
        assert_eq!(
            kinds,
            vec![
                FINDING_MISSING_OPERATION_DESCRIPTION,
                FINDING_MISSING_RESPONSE_SCHEMA,
                FINDING_UNRESOLVED_REF,
                FINDING_UNUSED_COMPONENT_SCHEMA,
                FINDING_UNUSED_COMPONENT_SCHEMA,
            ]
        );
        assert_eq!(result.findings[0].task_id, "route:GET /api/runs");
        assert_eq!(result.findings[0].pointer, route_base);
        assert_eq!(
            result.findings[1].pointer,
            append_token(&append_token(&route_base, "responses"), "201")
        );
        assert_eq!(
            result.findings[2].pointer,
            append_token(&append_token(&route_base, "responses"), "404")
        );
        assert_eq!(result.findings[3].task_id, "schema:Unused");
        assert_eq!(result.findings[4].task_id, "schema:UnusedOther");

        let store = app.store().expect("store");
        let tasks = store
            .list_tasks(Some(TaskKind::Requeue), None)
            .expect("requeues");
        assert_eq!(tasks.len(), 3);
        let route_task = store
            .get_task("requeue:GET /api/runs")
            .expect("get")
            .expect("route requeue");
        assert_eq!(route_task.kind, TaskKind::Requeue);
        assert_eq!(route_task.target_key, "GET /api/runs");
        assert_eq!(route_task.status, TaskStatus::Pending);
        let route_payload =
            match TaskPayload::from_json(route_task.payload_json.as_deref().unwrap())
                .expect("parse payload")
            {
                TaskPayload::Requeue(payload) => payload,
                other => panic!("expected requeue payload, got {other:?}"),
            };
        assert_eq!(route_payload.task_id, "requeue:GET /api/runs");
        assert_eq!(route_payload.target_key, "GET /api/runs");
        assert_eq!(route_payload.reason, FINDING_MISSING_OPERATION_DESCRIPTION);
        assert_eq!(
            route_payload.hygiene_finding.as_deref(),
            Some(FINDING_MISSING_OPERATION_DESCRIPTION)
        );
        assert_eq!(
            route_payload.canonical_task_id.as_deref(),
            Some("route:GET /api/runs")
        );
        assert_eq!(route_payload.canonical_kind.as_deref(), Some("route"));
        assert_eq!(route_payload.pointer.as_deref(), Some(route_base.as_str()));
        assert_eq!(route_payload.element_kind.as_deref(), Some("operation"));
        assert!(route_payload.expected.is_some());
        assert!(route_payload.observed.is_some());
        assert_eq!(route_payload.http_status, None);
        assert_eq!(route_payload.response_json, None);
        assert!(route_payload.source_kind.is_none());

        let schema_task = store
            .get_task("requeue:Unused")
            .expect("get")
            .expect("schema requeue");
        assert_eq!(schema_task.target_key, "Unused");
        assert_eq!(
            schema_task.discovery_source.as_deref(),
            Some("adapter_static")
        );
        let schema_payload =
            match TaskPayload::from_json(schema_task.payload_json.as_deref().unwrap())
                .expect("parse payload")
            {
                TaskPayload::Requeue(payload) => payload,
                other => panic!("expected requeue payload, got {other:?}"),
            };
        assert_eq!(schema_payload.reason, FINDING_UNUSED_COMPONENT_SCHEMA);
        assert_eq!(
            schema_payload.hygiene_finding.as_deref(),
            Some(FINDING_UNUSED_COMPONENT_SCHEMA)
        );
        assert_eq!(
            schema_payload.canonical_task_id.as_deref(),
            Some("schema:Unused")
        );
        assert_eq!(schema_payload.canonical_kind.as_deref(), Some("schema"));
        assert_eq!(
            schema_payload.source_kind,
            Some(SourceKind::DeterministicStatic)
        );
        assert_eq!(
            schema_payload.pointer.as_deref(),
            Some(schema_pointer("Unused").as_str())
        );
        assert_eq!(schema_payload.element_kind.as_deref(), Some("requestField"));
        assert!(schema_payload.source_spans.declaration_span.is_some());
        assert!(schema_task.payload_json.is_some());

        // Report counts reflect the enqueued hygiene requeues.
        let report = app.report().expect("report");
        assert_eq!(report.hygiene.requeue_tasks, 3);
        assert_eq!(report.hygiene.pending, 3);
        assert_eq!(report.hygiene.hygiene_findings, 3);
        assert_eq!(
            report
                .hygiene
                .by_hygiene_finding
                .get(FINDING_MISSING_OPERATION_DESCRIPTION),
            Some(&1)
        );
        assert_eq!(
            report
                .hygiene
                .by_hygiene_finding
                .get(FINDING_UNUSED_COMPONENT_SCHEMA),
            Some(&2)
        );
    }

    #[cfg(unix)]
    #[test]
    fn check_rerun_reopens_terminal_requeues_and_preserves_claimed_leases() {
        let dir = tempdir().expect("tempdir");
        let repo = dir.path();
        let stub = success_stub(repo);
        let mut app = App::init(repo).expect("init");
        let options = VimanamOptions::default().with_binary(&stub);
        let first = app.check(&options).expect("first check");
        assert_eq!(first.requeues_enqueued, 3);

        let batch = app
            .store_mut()
            .expect("store")
            .claim_batch_at(Some(TaskKind::Requeue), 3, 300, 1_000)
            .expect("claim all requeues");
        assert_eq!(batch.tasks.len(), 3);
        let claim_id = batch.claim_id.clone();
        let store = app.store_mut().expect("store");
        assert!(
            store
                .mark_done_for_claim("requeue:GET /api/runs", &claim_id)
                .expect("mark route done")
        );
        assert!(
            store
                .mark_excluded_for_claim("requeue:Unused", &claim_id)
                .expect("mark Unused excluded")
        );
        // `requeue:UnusedOther` remains claimed under `claim_id`.

        let second = app.check(&options).expect("second check");
        assert_eq!(second.requeues_enqueued, 3);
        let store = app.store().expect("store");
        let reopened_done = store
            .get_task("requeue:GET /api/runs")
            .expect("get")
            .expect("exists");
        assert_eq!(reopened_done.status, TaskStatus::Pending);
        assert_eq!(reopened_done.claim_id, None);
        assert_eq!(reopened_done.claimed_at, None);
        let reopened_excluded = store
            .get_task("requeue:Unused")
            .expect("get")
            .expect("exists");
        assert_eq!(reopened_excluded.status, TaskStatus::Pending);
        assert_eq!(reopened_excluded.claim_id, None);
        let claimed = store
            .get_task("requeue:UnusedOther")
            .expect("get")
            .expect("exists");
        assert_eq!(claimed.status, TaskStatus::Claimed);
        assert_eq!(claimed.claim_id.as_deref(), Some(claim_id.as_str()));
        assert!(claimed.claimed_at.is_some());
    }

    #[test]
    fn check_degrades_cleanly_when_vimanam_is_missing_or_too_old() {
        let dir = tempdir().expect("tempdir");
        let repo = dir.path();
        let app = App::init(repo).expect("init");
        let missing = VimanamOptions::default().with_binary(repo.join("no-such-vimanam"));
        let degraded = app.check(&missing).expect("missing binary is not an error");
        assert!(matches!(degraded.status, CheckStatus::Degraded { .. }));
        if let CheckStatus::Degraded { reason } = &degraded.status {
            assert!(reason.contains("not found"), "{reason}");
        }
        assert_eq!(degraded.version, None);
        assert!(degraded.findings.is_empty());
        assert_eq!(degraded.requeues_enqueued, 0);
        assert_eq!(degraded.file_sha256, None);
        assert_eq!(
            app.store()
                .expect("store")
                .list_tasks(Some(TaskKind::Requeue), None)
                .expect("requeues")
                .len(),
            0
        );

        #[cfg(unix)]
        {
            let old_stub = write_stub(
                repo,
                "vimanam-old",
                r#"if [ "$1" = "--version" ]; then
  echo "vimanam 1.7.0"
  exit 0
fi
if [ "$1" = "surface" ]; then
  echo "usage: vimanam [OPTIONS] <FILE>"
  echo "commands: diff help"
  exit 0
fi
exit 2"#,
            );
            let old = app
                .check(&VimanamOptions::default().with_binary(old_stub))
                .expect("old vimanam degrades");
            // 1.7.0 has no working surface subcommand: detect returns TooOld and
            // the app degrades cleanly with the version recorded.
            match old.status {
                CheckStatus::Degraded { reason } => {
                    assert!(reason.contains("surface"), "{reason}");
                    assert!(reason.contains("1.7.0"), "{reason}");
                }
                other => panic!("expected degraded, got {other:?}"),
            }
            assert_eq!(old.version.as_deref(), Some("1.7.0"));
            assert!(old.findings.is_empty());
            assert_eq!(old.requeues_enqueued, 0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn check_surface_failure_returns_structured_check_error() {
        let dir = tempdir().expect("tempdir");
        let repo = dir.path();
        let stub = write_stub(
            repo,
            "vimanam-failing",
            r#"if [ "$1" = "--version" ]; then
  echo "vimanam 2.7.0"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  exit 0
fi
if [ "$1" = "surface" ]; then
  echo "surface exploded" >&2
  exit 3
fi
exit 2"#,
        );
        let app = App::init(repo).expect("init");
        let err = app
            .check(&VimanamOptions::default().with_binary(stub))
            .expect_err("nonzero surface exit is an error");
        match err {
            AppError::Check(VimanamError::ExitStatus {
                operation,
                code,
                stderr_excerpt,
            }) => {
                assert_eq!(operation, "surface");
                assert_eq!(code, Some(3));
                assert!(
                    stderr_excerpt.contains("surface exploded"),
                    "{stderr_excerpt}"
                );
            }
            other => panic!("expected VimanamError::ExitStatus, got {other:?}"),
        }
        assert!(
            app.store()
                .expect("store")
                .list_tasks(Some(TaskKind::Requeue), None)
                .expect("requeues")
                .is_empty()
        );
    }

    #[test]
    fn check_explicit_missing_spec_is_an_error() {
        let dir = tempdir().expect("tempdir");
        let repo = dir.path();
        let app = App::init(repo).expect("init");
        let options = VimanamOptions::default()
            .with_binary(repo.join("missing-vimanam"))
            .with_spec("missing-spec.yaml");
        let err = app.check(&options).expect_err("missing explicit spec");
        assert!(matches!(err, AppError::Io(_)), "{err:?}");
        assert!(!repo.join("missing-spec.yaml").exists());
    }

    #[cfg(not(unix))]
    #[test]
    fn check_stub_tests_skip_on_non_unix() {
        // Shell-script stubs require Unix; the pure derivation tests in
        // io::vimanam and the missing-binary degradation test above still run.
    }
}
