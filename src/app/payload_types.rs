use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::adapters::{AdapterEnumValue, AdapterProperty, SecurityHint};
use crate::core::discovery::{DiscoverySource, Method, Transport};
use crate::core::fragment::{Citation, FragmentError, SourceKind};
use crate::io::store::{StoreError, TaskKind, TaskStatus};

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

/// Nasca crate version recorded in verification provenance.
pub const NASCA_VERSION: &str = env!("CARGO_PKG_VERSION");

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
    /// Kept property declarations of the schema, keyed by property name, with
    /// their verified citations. Dependency derivation records these as
    /// member spans so a field-only change in a shared DTO is noticed even
    /// when the declaration citation covers just the struct header (issue
    /// #103). Omitted when empty.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub property_citations: BTreeMap<String, SourceSpan>,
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
            property_citations: BTreeMap::new(),
        }
    }

    /// Attach one kept property declaration span.
    #[must_use]
    pub fn with_property_citation(
        mut self,
        property: impl Into<String>,
        citation: SourceSpan,
    ) -> Self {
        self.property_citations.insert(property.into(), citation);
        self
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
    /// The members of a schema that is an enum.
    pub enum_values: Vec<AdapterEnumValue>,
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
            enum_values: Vec::new(),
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
    /// Regex/converter constraints recorded while normalizing the route path
    /// (for example `id -> \d+`), keyed by parameter name.
    pub path_constraints: BTreeMap<String, String>,
    /// Sorted, deduplicated schema seeds derived from the handler signature
    /// and body when the adapter analyzed it (issue #102 completeness).
    pub schema_seeds: Vec<String>,
    /// Whether handler seed analysis was incomplete. `None` means the
    /// analysis result was not recorded, so completeness reports it as
    /// unknown rather than claiming the seeds are complete.
    pub schema_seed_unknown: Option<bool>,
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
            path_constraints: BTreeMap::new(),
            schema_seeds: Vec::new(),
            schema_seed_unknown: None,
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
    /// The members of a schema that is an enum, in the order of the code. A
    /// draft that has an `enum` has to list them all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enum_values: Vec<AdapterEnumValue>,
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
            enum_values: Vec::new(),
            nearby_schema_spans: BTreeMap::new(),
        }
    }

    /// Attach typed schema property metadata keyed by wire name.
    #[must_use]
    pub fn with_property_metadata(mut self, metadata: BTreeMap<String, AdapterProperty>) -> Self {
        self.property_metadata = metadata;
        self
    }

    /// Attach the members of a schema that is an enum.
    #[must_use]
    pub fn with_enum_values(mut self, values: Vec<AdapterEnumValue>) -> Self {
        self.enum_values = values;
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
            enum_values: Vec::new(),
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
            && self.enum_values.is_empty()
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
    /// Stable exclusion reason when this schema task is parked (for example
    /// `unreachable_schema` from reachable-only discovery, issue #90).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excluded_reason: Option<String>,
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
    /// Regex/converter constraints recorded while normalizing the route path
    /// (for example `id -> \d+` for aiohttp `{id:\d+}`), keyed by parameter
    /// name. Empty for unconstrained paths.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub path_constraints: BTreeMap<String, String>,
    /// Sorted, deduplicated schema seeds derived from the handler signature
    /// and body, when the adapter analyzed it (issue #102 completeness).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schema_seeds: Vec<String>,
    /// Whether handler seed analysis was incomplete. Omitted when it was not
    /// recorded (legacy payloads), which completeness treats as unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_seed_unknown: Option<bool>,
    /// Stable exclusion reason when this route task is retired (for example
    /// `removed_since` after `nasca refresh` found the route no longer in the
    /// source). Omitted for live tasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excluded_reason: Option<String>,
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
///   `response_json` is sanitized response JSON, which can hold personal data.
///   `nasca assemble --examples drop` deletes it.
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
    /// Why a declared dependency went stale (`fileMissing`, `rangeInvalid`,
    /// `contentMismatch`) when `reason` is `dependencyStale`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency_reason: Option<String>,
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
            dependency_reason: None,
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
            dependency_reason: None,
        }
    }

    /// Set the owning canonical schema task's draft source kind.
    #[must_use]
    pub fn with_source_kind(mut self, source_kind: SourceKind) -> Self {
        self.source_kind = Some(source_kind);
        self
    }
}
