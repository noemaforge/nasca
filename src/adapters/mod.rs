//! Framework adapter trait and registry.
//!
//! # Layer boundary
//!
//! This module owns framework-specific *static* discovery only. It builds on
//! the pure core models ([`crate::core::discovery`],
//! [`crate::core::fragment::Citation`]) and the citation gate
//! ([`crate::io::citation_reader`]), and stays independent of
//! [`crate::app`]: App converts [`AdapterRoute`] / [`AdapterSchema`] into its
//! own task inputs. Trust isolation holds by construction — adapters emit
//! claims with [`DiscoverySource::AdapterStatic`] and never verified or
//! observed evidence; the merge in `core::discovery` derives evidence from
//! the source alone.
//!
//! # Route identity
//!
//! Adapters report raw route path strings; the canonical
//! `(Method, Path)` identity used by the core merge is computed here via
//! [`canonical_route_path`] and [`route_key`] (placeholder normalization plus
//! a deterministic FNV-1a identity), so two adapters spelling the same route
//! as `/api/runs/{id}`, `/api/runs/:id`, and `/api/runs/<id>` collapse to one
//! route.
//!
//! Raw spellings stay the task identity. Before enqueueing, every adapter runs
//! [`path_template::normalize_path_template`] to classify its path: expressible
//! forms (`:id`, `{id}`, `{id:\d+}`, `:id(\d+)`, ...) stay raw here and are
//! normalized when the OpenAPI document is emitted, regex/converter
//! constraints are recorded on [`AdapterRoute::path_constraints`], and
//! unexpressible forms (wildcards, optional segments) are reported as
//! [`AdapterExclusion`]s with reason `unsupported_path_template`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::core::citation::SourceKind;
use crate::core::discovery::{
    Candidate, DiscoveredRoute, DiscoverySource, Method, RouteKey, Transport, merge_discovered,
};
use crate::core::fragment::{Citation, EnumValue, SchemaType, is_valid_route_path};
use crate::io::citation_reader::AnchorRules;

pub mod aiohttp;
pub mod blood;
pub mod express;
pub mod fallback;
pub mod fastapi;
pub mod glob;
pub mod go;
pub mod python_ha;
pub mod rust_axum;

/// Shared path-template normalization (see
/// [`crate::core::path_template`]); adapters call it to classify each
/// framework spelling before emitting a route.
pub mod path_template {
    pub use crate::core::path_template::{
        PathTemplate, PathTemplateIssue, REASON_INVALID_PARAMETER, REASON_MODIFIER,
        REASON_OPTIONAL_PARAMETER, REASON_WILDCARD, normalize_path_template,
    };
}

pub use aiohttp::AiohttpAdapter;
pub use blood::BloodAdapter;
pub use express::ExpressAdapter;
pub use fallback::{
    CitedElement, RegisterRouteError, RegisterRouteRequest, RegisterRouteResult, RouteVerification,
    register_route, register_verified_route, verify_route_citations,
};
pub use fastapi::FastApiAdapter;
pub use glob::{GlobPattern, glob_pattern_matches};
pub use go::GoAdapter;
pub use python_ha::PythonHaAdapter;
pub use rust_axum::RustAxumAdapter;

/// Error returned by a framework adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterError(pub String);

impl AdapterError {
    /// Construct an adapter error from any string-like message.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// The error message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AdapterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AdapterError {}

/// Static discovery payload produced by one framework adapter.
///
/// Mirrors the task inputs App builds from discovery: Phase 1.5 shared
/// schemas ([`AdapterSchema`]), Phase 2 routes ([`AdapterRoute`]), and routes
/// the adapter deliberately excludes ([`AdapterExclusion`]).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct AdapterDiscovery {
    /// Phase 2 route claims.
    pub routes: Vec<AdapterRoute>,
    /// Phase 1.5 shared schema definitions.
    pub schemas: Vec<AdapterSchema>,
    /// Routes the adapter deliberately excluded from route tasks.
    pub exclusions: Vec<AdapterExclusion>,
    /// OpenAPI `info.title` declared by the framework application itself
    /// (for example `FastAPI(title="...")`), when statically known and
    /// unambiguous. A discovery seed only: stored workspace metadata and
    /// explicit assemble flags take precedence.
    pub title: Option<String>,
    /// OpenAPI `info.version` declared by the framework application itself
    /// (for example `FastAPI(version=__version__)`), when statically known and
    /// unambiguous. A discovery seed only, like [`Self::title`].
    pub version: Option<String>,
}

impl AdapterDiscovery {
    /// A discovery payload with no routes, schemas, or exclusions.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// The canonical candidate claim of every discovered route
    /// ([`AdapterRoute::candidate`]).
    #[must_use]
    pub fn candidates(&self) -> Vec<Candidate> {
        self.routes.iter().map(AdapterRoute::candidate).collect()
    }
}

/// Discovery-time authentication hint from an adapter.
///
/// Carries the auth requirement an adapter observed while scanning source
/// (python-ha's `requires_auth = False/True`, default `true`). This is
/// metadata only: the citation-backed
/// [`SecurityDraft`](crate::core::fragment::SecurityDraft) is drafted and
/// gated later, so no citation is fabricated here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SecurityHint {
    /// Whether the route requires authentication.
    pub requires_auth: bool,
}

/// One Phase 2 route claim from an adapter, aligned field-for-field with
/// `app::RouteTaskInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterRoute {
    /// HTTP method.
    pub method: Method,
    /// Raw route path as declared in the source.
    pub path: String,
    /// How the route is served.
    pub transport: Transport,
    /// Where the claim came from (`AdapterStatic` for adapters).
    pub discovery_source: DiscoverySource,
    /// Router declaration citation.
    pub operation_citation: Citation,
    /// Handler declaration citation.
    pub handler_citation: Citation,
    /// Nearby struct/schema declaration spans keyed by schema name.
    pub nearby_schema_spans: BTreeMap<String, Citation>,
    /// Discovery-time auth hint observed in source, when the adapter has one.
    pub security: Option<SecurityHint>,
    /// Framework operation/view name declared in source, when the adapter has
    /// one (python-ha's `name = "..."` class attribute).
    pub view_name: Option<String>,
    /// Named schema types seeded from the handler signature/body when the
    /// adapter could analyze the handler (issue #90).
    pub schema_seeds: Vec<String>,
    /// True when the adapter could not determine the handler's schema seeds
    /// (inline/unknown handler, opaque return type, or unannotated Python
    /// handler), which makes reachable-only schema selection fail open.
    pub schema_seed_unknown: bool,
    /// Regex/converter constraints recorded while normalizing the route path
    /// (for example `id -> \d+` for aiohttp `{id:\d+}` or Express
    /// `:id(\d+)`). Keyed by the normalized parameter name; carried into the
    /// route task payload so a drafter can express the constraint on the
    /// parameter schema.
    pub path_constraints: BTreeMap<String, String>,
}

impl AdapterRoute {
    /// Construct a route claim with an `AdapterStatic` discovery source and no
    /// nearby schema spans.
    #[must_use]
    pub fn new(
        method: Method,
        path: impl Into<String>,
        transport: Transport,
        operation_citation: Citation,
        handler_citation: Citation,
    ) -> Self {
        Self {
            method,
            path: path.into(),
            transport,
            discovery_source: DiscoverySource::AdapterStatic,
            operation_citation,
            handler_citation,
            nearby_schema_spans: BTreeMap::new(),
            security: None,
            view_name: None,
            schema_seeds: Vec::new(),
            schema_seed_unknown: false,
            path_constraints: BTreeMap::new(),
        }
    }

    /// Override the discovery source.
    #[must_use]
    pub fn with_discovery_source(mut self, discovery_source: DiscoverySource) -> Self {
        self.discovery_source = discovery_source;
        self
    }

    /// Attach one nearby struct/schema declaration span.
    #[must_use]
    pub fn with_nearby_schema_span(mut self, name: impl Into<String>, span: Citation) -> Self {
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

    /// Attach sorted, deduplicated handler schema seeds and whether the
    /// handler seed analysis was incomplete (unknown).
    #[must_use]
    pub fn with_schema_seeds(
        mut self,
        seeds: impl IntoIterator<Item = String>,
        unknown: bool,
    ) -> Self {
        let mut seeds: Vec<String> = seeds.into_iter().collect();
        seeds.sort();
        seeds.dedup();
        self.schema_seeds = seeds;
        self.schema_seed_unknown = unknown;
        self
    }

    /// Attach regex/converter constraints recorded while normalizing the path.
    #[must_use]
    pub fn with_path_constraints(mut self, constraints: BTreeMap<String, String>) -> Self {
        self.path_constraints = constraints;
        self
    }

    /// Canonical route key (see [`route_key`]).
    #[must_use]
    pub fn route_key(&self) -> RouteKey {
        route_key(self.method, &self.path)
    }

    /// The canonical candidate claim for this route.
    #[must_use]
    pub fn candidate(&self) -> Candidate {
        Candidate {
            key: self.route_key(),
            source: self.discovery_source,
            transport: self.transport,
        }
    }

    /// Task id (`route:METHOD /path`) matching `app::build_route_task`.
    #[must_use]
    pub fn task_id(&self) -> String {
        format!("route:{} {}", self.method.as_str(), self.path)
    }
}

/// Typed per-property schema metadata surfaced by framework adapters.
///
/// Keys in [`AdapterSchema::property_metadata`] are effective wire/OpenAPI
/// property names; `rust_name` is the declaration identifier (for Python
/// schemas `rust_name == wire_name`). `item_type` records the element schema
/// type of array properties, and `type_name` records a referenced named type
/// (a `$ref`-like custom struct/class) when the adapter mapped an object to
/// one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterProperty {
    /// Declaration-side identifier (Rust field/variant name; Python field/key
    /// name).
    pub rust_name: String,
    /// Effective wire/OpenAPI property name (after `serde` renames, including
    /// `rename_all`).
    pub wire_name: String,
    /// Mapped JSON Schema type.
    pub schema_type: SchemaType,
    /// Whether the parent schema requires this property.
    pub required: bool,
    /// Whether the source annotation allows JSON `null` as well as its mapped
    /// type (Rust `Option<T>` without a skip, Python `Optional[...]`/`T |
    /// None`, TypeScript `T | null`). `None` means unknown: payloads written
    /// before issue #101 carry no value, and the nullability check skips them
    /// rather than assuming non-nullable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nullable: Option<bool>,
    /// Element schema type for array properties, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_type: Option<SchemaType>,
    /// Referenced named type (custom struct/class), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
    /// Every named type component referenced by the field's type, including
    /// inside nested generics (`Vec<Foo>` -> `Foo`, `Option<Vec<Bar>>` ->
    /// `Bar`, `HashMap<String, Foo>` -> `Foo`). Used to compute the transitive
    /// schema reachability closure (issue #90).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub type_refs: Vec<String>,
}

/// One member of an enum that the adapter read in full.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterEnumValue {
    /// The name of the member in the code.
    pub name: String,
    /// What is sent for it.
    pub value: EnumValue,
    /// Its declaration.
    pub citation: Citation,
}

impl AdapterProperty {
    /// Construct property metadata with no array item type or named type.
    #[must_use]
    pub fn new(
        rust_name: impl Into<String>,
        wire_name: impl Into<String>,
        schema_type: SchemaType,
        required: bool,
    ) -> Self {
        Self {
            rust_name: rust_name.into(),
            wire_name: wire_name.into(),
            schema_type,
            required,
            nullable: None,
            item_type: None,
            type_name: None,
            type_refs: Vec::new(),
        }
    }

    /// Attach whether the source allows JSON `null`.
    #[must_use]
    pub fn with_nullable(mut self, nullable: bool) -> Self {
        self.nullable = Some(nullable);
        self
    }

    /// Attach the array element schema type.
    #[must_use]
    pub fn with_item_type(mut self, item_type: Option<SchemaType>) -> Self {
        self.item_type = item_type;
        self
    }

    /// Attach the referenced named type.
    #[must_use]
    pub fn with_type_name(mut self, type_name: Option<String>) -> Self {
        self.type_name = type_name;
        self
    }

    /// Attach every named type component referenced by the property type.
    #[must_use]
    pub fn with_type_refs(mut self, type_refs: impl IntoIterator<Item = String>) -> Self {
        let mut type_refs: Vec<String> = type_refs.into_iter().collect();
        type_refs.sort();
        type_refs.dedup();
        self.type_refs = type_refs;
        self
    }
}

/// One Phase 1.5 shared schema claim from an adapter, aligned field-for-field
/// with `app::SchemaTaskInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterSchema {
    /// Component schema name.
    pub name: String,
    /// Whether the adapter derived the schema deterministically.
    pub source_kind: SourceKind,
    /// Where the schema claim came from (`AdapterStatic` for adapters).
    pub discovery_source: DiscoverySource,
    /// Declaration source span.
    pub declaration_span: Citation,
    /// Property source spans keyed by property name (the effective wire name).
    pub property_spans: BTreeMap<String, Citation>,
    /// Typed property metadata keyed by effective wire/OpenAPI property name.
    pub property_metadata: BTreeMap<String, AdapterProperty>,
    /// The members of a schema that is an enum, in the order of the code. Empty
    /// for any other schema and for an enum that could not be read in full.
    pub enum_values: Vec<AdapterEnumValue>,
}

impl AdapterSchema {
    /// Construct a schema claim with an `AdapterStatic` discovery source and
    /// no property spans or metadata.
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        source_kind: SourceKind,
        declaration_span: Citation,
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
    pub fn with_property_span(mut self, name: impl Into<String>, span: Citation) -> Self {
        self.property_spans.insert(name.into(), span);
        self
    }

    /// Attach one property's typed metadata, keyed by its effective wire name.
    #[must_use]
    pub fn with_property_metadata(
        mut self,
        wire_name: impl Into<String>,
        metadata: AdapterProperty,
    ) -> Self {
        self.property_metadata.insert(wire_name.into(), metadata);
        self
    }

    /// Task id (`schema:NAME`) matching `app::build_schema_task`.
    #[must_use]
    pub fn task_id(&self) -> String {
        format!("schema:{}", self.name)
    }

    /// Every named schema referenced by this schema's properties (from
    /// [`AdapterProperty::type_refs`] and, for older metadata, `type_name`).
    #[must_use]
    pub fn referenced_schemas(&self) -> BTreeSet<String> {
        let mut refs = BTreeSet::new();
        for property in self.property_metadata.values() {
            refs.extend(property.type_refs.iter().cloned());
            if let Some(type_name) = &property.type_name {
                refs.insert(type_name.clone());
            }
        }
        refs
    }
}

/// Which discovered schemas a discovery run keeps reachable (issue #90).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SchemaSelection {
    /// Keep only schemas reachable from discovered route handler seeds
    /// (transitive closure over property type references). Unreachable schema
    /// tasks are parked as `excluded` with reason `unreachable_schema`.
    #[default]
    Reachable,
    /// Keep every discovered schema (the pre-issue-#90 behavior).
    All,
}

impl SchemaSelection {
    /// Stable lowercase spelling (`"reachable"` / `"all"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reachable => "reachable",
            Self::All => "all",
        }
    }

    /// Parse a lowercase spelling (`"reachable"` / `"all"`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "reachable" => Some(Self::Reachable),
            "all" => Some(Self::All),
            _ => None,
        }
    }
}

/// Discovery options shared by the CLI, MCP server, and [`AdapterRegistry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiscoverOptions {
    /// Scan test code (`tests/`, `benches/`, `examples/`, `#[cfg(test)]`
    /// items, Python `test_*.py`/`*_test.py`/`conftest.py`) as API surface
    /// instead of excluding it with reason `test_code`.
    pub include_tests: bool,
    /// Schema reachability selection (`reachable` by default, issue #90).
    pub schemas: SchemaSelection,
}

impl Default for DiscoverOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl DiscoverOptions {
    /// Default discovery: production code only, test code excluded, and only
    /// schemas reachable from routes kept pending (unreachable schemas are
    /// parked as `excluded` with reason `unreachable_schema`).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            include_tests: false,
            schemas: SchemaSelection::Reachable,
        }
    }

    /// Set whether test code is scanned as API surface.
    #[must_use]
    pub const fn with_include_tests(mut self, include_tests: bool) -> Self {
        self.include_tests = include_tests;
        self
    }

    /// Set schema reachability selection.
    #[must_use]
    pub const fn with_schemas(mut self, schemas: SchemaSelection) -> Self {
        self.schemas = schemas;
        self
    }
}

/// Whether an [`AdapterExclusion`] describes a route or skipped test source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExclusionKind {
    /// A route path the adapter excluded (for example `route_service`).
    #[default]
    Route,
    /// Test code skipped by default (`reason = "test_code"`); `path` is a
    /// repo-relative source file/directory path rather than a route path.
    TestCode,
}

/// One route or test-source exclusion reported by an adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterExclusion {
    /// HTTP method of the excluded route (ignored for [`ExclusionKind::TestCode`]).
    pub method: Method,
    /// Raw route path for route exclusions, or the repo-relative source path
    /// for [`ExclusionKind::TestCode`].
    pub path: String,
    /// Why the exclusion was reported (stable machine-readable reason, e.g.
    /// `route_service` or `test_code`).
    pub reason: String,
    /// Distinguishes route exclusions from skipped test sources.
    pub kind: ExclusionKind,
}

impl AdapterExclusion {
    /// Construct a route exclusion.
    #[must_use]
    pub fn new(method: Method, path: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            method,
            path: path.into(),
            reason: reason.into(),
            kind: ExclusionKind::Route,
        }
    }

    /// Construct a test-code exclusion for a repo-relative source path.
    #[must_use]
    pub fn test_code(path: impl Into<String>) -> Self {
        Self {
            method: Method::Get,
            path: path.into(),
            reason: REASON_TEST_CODE.to_owned(),
            kind: ExclusionKind::TestCode,
        }
    }

    /// Whether this excludes skipped test code rather than a route.
    #[must_use]
    pub const fn is_test_code(&self) -> bool {
        matches!(self.kind, ExclusionKind::TestCode)
    }
}

/// Stable exclusion reason for test code skipped by default.
pub const REASON_TEST_CODE: &str = "test_code";

/// Stable exclusion reason for schema tasks parked by reachable-only
/// discovery (issue #90).
pub const REASON_UNREACHABLE_SCHEMA: &str = "unreachable_schema";

/// Framework-specific deterministic scanner.
///
/// Object-safe: the registry stores `Box<dyn FrameworkAdapter>`.
pub trait FrameworkAdapter: Send + Sync {
    /// Stable adapter identifier (e.g. `"rust-axum"`, `"python-ha"`).
    fn id(&self) -> &'static str;

    /// Cheap auto-detection on a target repository.
    fn detect(&self, repo: &Path) -> bool;

    /// Deterministically discover Phase 1.5 shared schemas and Phase 2 routes
    /// with default options (test code excluded unless the adapter is asked
    /// to include it).
    fn discover(
        &self,
        repo: &Path,
        includes: &[GlobPattern],
    ) -> Result<AdapterDiscovery, AdapterError> {
        self.discover_with_options(repo, includes, DiscoverOptions::default())
    }

    /// Deterministically discover schemas, routes, and exclusions with
    /// explicit options. Adapters that do not implement test-code filtering
    /// inherit the default delegation to [`Self::discover`].
    fn discover_with_options(
        &self,
        repo: &Path,
        includes: &[GlobPattern],
        options: DiscoverOptions,
    ) -> Result<AdapterDiscovery, AdapterError> {
        let _ = options;
        self.discover(repo, includes)
    }

    /// Framework symbol spellings accepted for HTTP status `code` — including
    /// `200` (e.g. `StatusCode::OK`, `HTTPStatus.OK`), since the rule-5 anchor
    /// check consults these symbols for every status code while
    /// `implicit_ok_markers` is only consulted for `200`.
    fn status_symbols(&self, code: u16) -> &'static [&'static str];

    /// Return-expression markers that justify an implicit 200 OK citation.
    fn implicit_ok_markers(&self) -> &'static [&'static str];
}

/// Borrowed rule-5 anchor tables bound to one adapter.
///
/// Bridges [`FrameworkAdapter`] to the citation gate's
/// [`AnchorRules`](crate::io::citation_reader::AnchorRules): the status-symbol
/// function is boxed once and lent out per gate call.
///
/// ```ignore
/// let bound = AdapterAnchorRules::new(&registry.iter().next().unwrap());
/// let rules = bound.rules();
/// reader.verify_element_batch(&elements, &rules);
/// ```
pub struct AdapterAnchorRules<'a> {
    status_symbols: Box<dyn Fn(u16) -> &'static [&'static str] + 'a>,
    implicit_ok_markers: &'static [&'static str],
}

impl<'a> AdapterAnchorRules<'a> {
    /// Bind the anchor tables of `adapter`.
    #[must_use]
    pub fn new(adapter: &'a dyn FrameworkAdapter) -> Self {
        Self {
            status_symbols: Box::new(move |code| adapter.status_symbols(code)),
            implicit_ok_markers: adapter.implicit_ok_markers(),
        }
    }

    /// The adapter-declared status symbol spellings for `code`.
    #[must_use]
    pub fn status_symbols(&self, code: u16) -> &'static [&'static str] {
        (self.status_symbols)(code)
    }

    /// The adapter-declared implicit-200 return-expression markers.
    #[must_use]
    pub const fn implicit_ok_markers(&self) -> &'static [&'static str] {
        self.implicit_ok_markers
    }

    /// Lend the [`AnchorRules`] consumed by the citation gate.
    #[must_use]
    pub fn rules(&self) -> AnchorRules<'_> {
        AnchorRules::new(|code| (self.status_symbols)(code), self.implicit_ok_markers)
    }
}

impl fmt::Debug for AdapterAnchorRules<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdapterAnchorRules")
            .field("implicit_ok_markers", &self.implicit_ok_markers)
            .finish_non_exhaustive()
    }
}

/// Anchor tables unioned across adapters (T4.x seam).
///
/// [`AdapterRegistry::anchor_rules`] folds every registered adapter into one
/// policy: [`Self::status_symbols`] unions the symbol spellings each adapter
/// declares for a status code (registration order, then declaration order,
/// duplicates removed), and [`Self::implicit_ok_markers`] concatenates every
/// adapter's implicit-200 markers in registration order (duplicates removed).
/// The status-symbol union is collected over the valid HTTP status range
/// `100..=599`.
///
/// # Empty policy for unsupported frameworks
///
/// An empty registry, or a repository no adapter detects, yields empty rules:
/// no status symbols and no implicit-200 markers. The citation gate then
/// fails closed for anchors that need a framework symbol (an explicit numeric
/// literal still anchors a status code). Unsupported frameworks get no anchor
/// vocabulary rather than a guessed one; [`AnchorRules::empty`] has the same
/// fail-closed behaviour.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CombinedAnchorRules {
    status_symbols: BTreeMap<u16, Vec<&'static str>>,
    implicit_ok_markers: Vec<&'static str>,
}

impl CombinedAnchorRules {
    /// The union of adapter-declared status symbol spellings for `code`.
    #[must_use]
    pub fn status_symbols(&self, code: u16) -> &[&'static str] {
        self.status_symbols.get(&code).map_or(&[], Vec::as_slice)
    }

    /// The concatenated adapter-declared implicit-200 return-expression
    /// markers.
    #[must_use]
    pub fn implicit_ok_markers(&self) -> &[&'static str] {
        &self.implicit_ok_markers
    }

    /// Whether the combined policy has no status symbols and no markers.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.status_symbols.is_empty() && self.implicit_ok_markers.is_empty()
    }

    /// Lend the [`AnchorRules`] consumed by the citation gate.
    #[must_use]
    pub fn rules(&self) -> AnchorRules<'_> {
        AnchorRules::new(
            |code| self.status_symbols(code),
            self.implicit_ok_markers.as_slice(),
        )
    }
}

/// Registry of framework adapters in deterministic registration order.
#[derive(Default)]
pub struct AdapterRegistry {
    adapters: Vec<Box<dyn FrameworkAdapter>>,
}

impl fmt::Debug for AdapterRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdapterRegistry")
            .field("adapter_ids", &self.adapter_ids())
            .finish()
    }
}

impl AdapterRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A registry with the built-in adapters (`rust-axum`, `python-ha`,
    /// `python-aiohttp`, `express`, `fastapi`, `go`, `blood`) registered in
    /// that order.
    #[must_use]
    pub fn with_builtin_adapters() -> Self {
        let mut registry = Self::new();
        registry
            .register(Box::new(RustAxumAdapter))
            .expect("rust-axum is not yet registered");
        registry
            .register(Box::new(PythonHaAdapter))
            .expect("python-ha is not yet registered");
        registry
            .register(Box::new(AiohttpAdapter))
            .expect("python-aiohttp is not yet registered");
        registry
            .register(Box::new(ExpressAdapter))
            .expect("express is not yet registered");
        registry
            .register(Box::new(FastApiAdapter))
            .expect("fastapi is not yet registered");
        registry
            .register(Box::new(GoAdapter))
            .expect("go is not yet registered");
        registry
            .register(Box::new(BloodAdapter))
            .expect("blood is not yet registered");
        registry
    }

    /// Register one adapter. Duplicate adapter ids are rejected.
    pub fn register(&mut self, adapter: Box<dyn FrameworkAdapter>) -> Result<(), AdapterError> {
        let id = adapter.id();
        if self.adapters.iter().any(|existing| existing.id() == id) {
            return Err(AdapterError::new(format!(
                "adapter id {id:?} is already registered"
            )));
        }
        self.adapters.push(adapter);
        Ok(())
    }

    /// Adapter ids in registration order.
    #[must_use]
    pub fn adapter_ids(&self) -> Vec<&'static str> {
        self.adapters.iter().map(|adapter| adapter.id()).collect()
    }

    /// Iterate the registered adapters in registration order.
    pub fn iter(&self) -> impl Iterator<Item = &dyn FrameworkAdapter> {
        self.adapters.iter().map(|adapter| adapter.as_ref())
    }

    /// Union the rule-5 anchor tables of every registered adapter.
    ///
    /// Status symbols for each code in `100..=599` are unioned across
    /// adapters in registration order; implicit-200 markers are concatenated
    /// in registration order; duplicates are removed preserving first
    /// occurrence. An empty registry produces an empty policy that fails
    /// closed — see [`CombinedAnchorRules`] for the unsupported-framework
    /// policy.
    #[must_use]
    pub fn anchor_rules(&self) -> CombinedAnchorRules {
        self.anchor_rules_where(|_| true)
    }

    /// Union the rule-5 anchor tables of every registered adapter whose
    /// [`FrameworkAdapter::detect`] returns `true` for `repo`.
    ///
    /// An adapter that does not detect the repository contributes no status
    /// symbols and no markers, matching the empty-policy rule for unsupported
    /// frameworks described on [`CombinedAnchorRules`].
    #[must_use]
    pub fn detected_anchor_rules(&self, repo: &Path) -> CombinedAnchorRules {
        self.anchor_rules_where(|adapter| adapter.detect(repo))
    }

    fn anchor_rules_where(
        &self,
        mut include: impl FnMut(&dyn FrameworkAdapter) -> bool,
    ) -> CombinedAnchorRules {
        let mut status_symbols: BTreeMap<u16, Vec<&'static str>> = BTreeMap::new();
        let mut implicit_ok_markers: Vec<&'static str> = Vec::new();
        for adapter in &self.adapters {
            if !include(adapter.as_ref()) {
                continue;
            }
            for code in 100..=599u16 {
                let symbols = adapter.status_symbols(code);
                if symbols.is_empty() {
                    continue;
                }
                let entry = status_symbols.entry(code).or_default();
                for symbol in symbols {
                    if !entry.contains(symbol) {
                        entry.push(*symbol);
                    }
                }
            }
            for marker in adapter.implicit_ok_markers() {
                if !implicit_ok_markers.contains(marker) {
                    implicit_ok_markers.push(*marker);
                }
            }
        }
        CombinedAnchorRules {
            status_symbols,
            implicit_ok_markers,
        }
    }

    /// Ids of the adapters whose [`FrameworkAdapter::detect`] returns `true`
    /// for `repo`, in registration order.
    #[must_use]
    pub fn detect_all(&self, repo: &Path) -> Vec<&'static str> {
        self.adapters
            .iter()
            .filter(|adapter| adapter.detect(repo))
            .map(|adapter| adapter.id())
            .collect()
    }

    /// Run [`FrameworkAdapter::discover`] across every detecting adapter and
    /// merge the results deterministically.
    ///
    /// Only adapters whose `detect` returns `true` run; an adapter whose
    /// `discover` fails, or that emits a route or exclusion path which is
    /// empty, relative, or contains whitespace/control characters, aborts the
    /// whole discovery with an [`AdapterError`] naming the adapter.
    ///
    /// Route claims are merged with [`merge_discovered`] (one canonical route
    /// per `(Method, Path)`, `AdapterStatic` precedence, no double count, no
    /// observed evidence). The [`AdapterRoute`] attached to each merged route
    /// is the first claim in registration order matching the merged key,
    /// source, and transport: the core merge picks the winning transport
    /// first (e.g. `Http` beats `Sse`), and registration order only breaks
    /// ties between claims with identical key, source, and transport.
    ///
    /// Schemas are deduplicated by name and exclusions by canonical route key
    /// ([`route_key`], so placeholder spellings such as `/internal/{id}` and
    /// `/internal/:id` dedupe); the first adapter in registration order wins
    /// in both cases.
    pub fn discover(
        &self,
        repo: &Path,
        includes: &[GlobPattern],
    ) -> Result<RegistryDiscovery, AdapterError> {
        self.discover_with_options(repo, includes, DiscoverOptions::default())
    }

    /// Like [`Self::discover`], with explicit [`DiscoverOptions`].
    pub fn discover_with_options(
        &self,
        repo: &Path,
        includes: &[GlobPattern],
        options: DiscoverOptions,
    ) -> Result<RegistryDiscovery, AdapterError> {
        let mut discoveries: Vec<(&'static str, AdapterDiscovery)> = Vec::new();
        for adapter in &self.adapters {
            if !adapter.detect(repo) {
                continue;
            }
            let id = adapter.id();
            let discovery = adapter
                .discover_with_options(repo, includes, options)
                .map_err(|err| {
                    AdapterError::new(format!("adapter {id} discovery failed: {err}"))
                })?;
            for route in &discovery.routes {
                validate_adapter_path(id, "route", &route.path)?;
            }
            for exclusion in &discovery.exclusions {
                if exclusion.is_test_code() {
                    validate_source_path(id, &exclusion.path)?;
                } else {
                    validate_adapter_path(id, "exclusion", &exclusion.path)?;
                }
            }
            discoveries.push((id, discovery));
        }

        let mut result = RegistryDiscovery {
            adapters_used: discoveries.iter().map(|(id, _)| *id).collect(),
            ..RegistryDiscovery::default()
        };

        let mut claims: Vec<Candidate> = Vec::new();
        for (_, discovery) in &discoveries {
            claims.extend(discovery.candidates());
        }
        for merged in merge_discovered(&claims) {
            let claim = discoveries
                .iter()
                .flat_map(|(_, discovery)| discovery.routes.iter())
                .find(|route| {
                    let candidate = route.candidate();
                    candidate.key == merged.key
                        && candidate.source == merged.source
                        && candidate.transport == merged.transport
                })
                .cloned()
                .ok_or_else(|| {
                    let path_hint = discoveries
                        .iter()
                        .flat_map(|(_, discovery)| discovery.routes.iter())
                        .find(|route| route.route_key() == merged.key)
                        .map_or("<unknown>", |route| route.path.as_str());
                    AdapterError::new(format!(
                        "merged route {} {} has no matching adapter claim",
                        merged.key.method.as_str(),
                        path_hint
                    ))
                })?;
            result.routes.push(MergedRoute { claim, merged });
        }

        let mut seen_schemas: HashSet<&str> = HashSet::new();
        for (_, discovery) in &discoveries {
            for schema in &discovery.schemas {
                if seen_schemas.insert(schema.name.as_str()) {
                    result.schemas.push(schema.clone());
                }
            }
        }

        let mut seen_exclusions: HashSet<RouteKey> = HashSet::new();
        let mut seen_source_exclusions: HashSet<String> = HashSet::new();
        for (_, discovery) in &discoveries {
            if result.title.is_none() {
                result.title = discovery.title.clone();
            }
            if result.version.is_none() {
                result.version = discovery.version.clone();
            }
            for exclusion in &discovery.exclusions {
                if exclusion.is_test_code() {
                    if seen_source_exclusions.insert(exclusion.path.clone()) {
                        result.exclusions.push(exclusion.clone());
                    }
                } else if seen_exclusions.insert(route_key(exclusion.method, &exclusion.path)) {
                    result.exclusions.push(exclusion.clone());
                }
            }
        }

        Ok(result)
    }
}

/// Merged discovery output of [`AdapterRegistry::discover`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RegistryDiscovery {
    /// Ids of the adapters that detected the repo and ran discovery, in
    /// registration order.
    pub adapters_used: Vec<&'static str>,
    /// Merged Phase 2 routes in canonical order.
    pub routes: Vec<MergedRoute>,
    /// Deduplicated Phase 1.5 shared schemas, first adapter wins.
    pub schemas: Vec<AdapterSchema>,
    /// Deduplicated exclusions, first adapter wins.
    pub exclusions: Vec<AdapterExclusion>,
    /// OpenAPI `info.title` seed declared by the first adapter (registration
    /// order) that reports one.
    pub title: Option<String>,
    /// OpenAPI `info.version` seed declared by the first adapter
    /// (registration order) that reports one.
    pub version: Option<String>,
}

impl RegistryDiscovery {
    /// The canonical candidate claim of every merged route, for downstream
    /// merges (for example with fallback `register-route` candidates).
    #[must_use]
    pub fn candidates(&self) -> Vec<Candidate> {
        self.routes.iter().map(MergedRoute::candidate).collect()
    }

    /// The merged-route views of every route.
    #[must_use]
    pub fn merged_routes(&self) -> Vec<DiscoveredRoute> {
        self.routes.iter().map(|route| route.merged).collect()
    }
}

/// One canonical route after the registry merge: the winning full claim plus
/// the core merge verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedRoute {
    /// The winning [`AdapterRoute`] claim (first adapter in registration
    /// order among claims with the merged key, source, and transport).
    pub claim: AdapterRoute,
    /// The core merge verdict (`DiscoveredRoute`).
    pub merged: DiscoveredRoute,
}

impl MergedRoute {
    /// The canonical candidate claim of this route.
    #[must_use]
    pub const fn candidate(&self) -> Candidate {
        Candidate {
            key: self.merged.key,
            source: self.merged.source,
            transport: self.merged.transport,
        }
    }
}

/// Canonical form of a route path: simple-identifier placeholder segments
/// (`{name}`, `:name`, `<name>`) collapse to `{}`, empty segments (leading,
/// trailing, and doubled slashes) are dropped, and the root path stays `/`.
///
/// `/api/runs/{id}`, `/api/runs/:id`, `/api/runs/<id>`, and
/// `/api/runs/{run_id}/` all canonicalize to `/api/runs/{}`.
///
/// # Catch-all and constrained placeholders
///
/// Only simple identifiers (`[A-Za-z_][A-Za-z0-9_]*`) collapse. Wildcard or
/// constrained parameter spellings — axum catch-alls like `{*rest}`, aiohttp
/// regex constraints like `{id:[0-9]+}`, Flask converters like `<int:id>`,
/// and names starting with a digit like `{1id}` — stay literal and therefore
/// remain *distinct* route identities from `{id}` and from each other (for
/// example `/files/{*rest}` and `/files/{id}` do not collide, and
/// `{id:[0-9]+}` and `{id:[a-z]+}` stay distinct). An already-canonical `{}`
/// stays `{}`. Callers that need constrained or catch-all placeholders
/// unified must canonicalize the path themselves before computing a key.
///
/// # Empty input
///
/// An empty path canonicalizes like `/`. Callers must validate raw paths
/// first ([`validate_route_path`]); the registry rejects adapter-emitted
/// paths that fail validation.
#[must_use]
pub fn canonical_route_path(path: &str) -> String {
    let segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(canonical_segment)
        .collect();
    if segments.is_empty() {
        return "/".to_owned();
    }
    let mut out = String::with_capacity(path.len());
    for segment in segments {
        out.push('/');
        out.push_str(segment);
    }
    out
}

/// Canonicalize one path segment: simple-identifier placeholder segments
/// become `{}`.
fn canonical_segment(segment: &str) -> &str {
    if is_placeholder_segment(segment) {
        "{}"
    } else {
        segment
    }
}

/// Whether a segment is a path-parameter placeholder with a simple identifier
/// name: `{name}`, `<name>`, or `:name`, where `name` matches
/// `[A-Za-z_][A-Za-z0-9_]*`.
///
/// A bare `{}` is already canonical and stays as is; wildcard or constrained
/// spellings (`{*rest}`, `{id:[0-9]+}`, `<int:id>`) are not placeholders and
/// stay literal.
fn is_placeholder_segment(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    if bytes.len() > 2 && bytes[0] == b'{' && bytes[bytes.len() - 1] == b'}' {
        return is_simple_identifier(&segment[1..segment.len() - 1]);
    }
    if bytes.len() >= 3 && bytes[0] == b'<' && bytes[bytes.len() - 1] == b'>' {
        return is_simple_identifier(&segment[1..segment.len() - 1]);
    }
    match segment.strip_prefix(':') {
        Some(rest) => is_simple_identifier(rest),
        None => false,
    }
}

/// Whether `value` is a simple identifier: `[A-Za-z_][A-Za-z0-9_]*`.
fn is_simple_identifier(value: &str) -> bool {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// Deterministic 64-bit identity of a route path: FNV-1a over the bytes of
/// [`canonical_route_path`].
///
/// FNV-1a is computed in-process and stable across releases (unlike
/// `std`'s randomized hashers), which is all the `core::discovery`
/// `Path = u64` identity requires.
///
/// # Collision assumption
///
/// A 64-bit hash is not collision-free: two distinct canonical path strings
/// can, in principle (and adversarially), map to the same `u64`, and the pure
/// `core::discovery` merge would then treat them as the same route. Callers
/// that need a collision-free mapping — in particular App/Merge pointer
/// mapping from canonical path strings to `Path = u64` and back — should
/// keep a bidirectional map (`canonical path string <-> u64`) for the
/// discovery run and detect collisions (for example reject or disambiguate
/// when a new canonical string hashes to an identity already owned by a
/// different string) rather than relying on the hash alone.
#[must_use]
pub fn route_path_identity(path: &str) -> u64 {
    const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let canonical = canonical_route_path(path);
    let mut hash = FNV_OFFSET_BASIS;
    for byte in canonical.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// Canonical `(Method, Path)` route key for a raw path string.
///
/// `path` must be a validated raw route path (non-empty, starting with `/`,
/// no whitespace or control characters — see [`validate_route_path`]); the
/// registry enforces this for adapter-emitted paths and the fallback enforces
/// it for `register-route`. An empty path is not rejected here and hashes
/// like `/` (see [`canonical_route_path`]).
#[must_use]
pub fn route_key(method: Method, path: &str) -> RouteKey {
    RouteKey {
        method,
        path: route_path_identity(path),
    }
}

/// Validate an adapter-emitted route or exclusion path, naming the adapter in
/// the error.
fn validate_adapter_path(adapter_id: &str, kind: &str, path: &str) -> Result<(), AdapterError> {
    if is_valid_route_path(path) {
        return Ok(());
    }
    Err(AdapterError::new(format!(
        "adapter {adapter_id} emitted invalid {kind} path {path:?}: must start with '/' and \
         contain no whitespace or control characters"
    )))
}

/// Validate a repo-relative test-code exclusion path (non-empty, not
/// absolute, and without `..` traversal segments).
fn validate_source_path(adapter_id: &str, path: &str) -> Result<(), AdapterError> {
    let clean = !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\0')
        && !path
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..");
    if clean {
        return Ok(());
    }
    Err(AdapterError::new(format!(
        "adapter {adapter_id} emitted invalid test-code exclusion path {path:?}: must be a \
         non-empty repo-relative path without '.' or '..' segments"
    )))
}

/// Validate a raw route path for registration: non-empty, starting with `/`,
/// and containing no whitespace or control characters (the shared rule in
/// [`crate::core::fragment::is_valid_route_path`]).
pub fn validate_route_path(path: &str) -> Result<(), fallback::RegisterRouteError> {
    if is_valid_route_path(path) {
        Ok(())
    } else {
        Err(fallback::RegisterRouteError::InvalidPath {
            path: path.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests;
