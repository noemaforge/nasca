//! Sole writer of OpenAPI 3.1.0 YAML and the `evidence.json` sidecar.
//!
//! Models never write raw OpenAPI YAML. They submit typed `DraftFragment`
//! payloads; [`crate::core::citation`] / [`crate::io::citation_reader`] verify
//! every citation deterministically; and this module is the only place that
//! renders the public OpenAPI 3.1.0 document. It is pure: it takes verified
//! fragments plus verified pointer evidence and returns strings, with no
//! filesystem or network I/O.
//!
//! # OpenAPI 3.1.0 / JSON Schema 2020-12
//!
//! - The document always starts with `openapi: "3.1.0"`.
//! - Nullable types are rendered as JSON Schema 2020-12 type arrays
//!   (`type: ["string", "null"]`), never as the OpenAPI 3.0 `nullable: true`
//!   keyword. Optionality is expressed through the object-level `required`
//!   array. [`json_schema_type_array`] is the single mapping helper; callers
//!   mark a property/field pointer nullable via
//!   [`EmitInput::with_nullable_pointers`].
//! - Shared schemas live under `components.schemas`; route
//!   `request_body`/`response` `schema_ref`s emit
//!   `$ref: "#/components/schemas/{escaped name}"` and are checked for
//!   closure before rendering (a dangling ref is [`EmitError::DanglingRef`]).
//!   Unused schemas are still emitted; hygiene reports them later.
//! - Discovered routes are emitted under `paths` (including SSE and
//!   WebSocket routes). Non-HTTP transports carry an `x-transport` extension
//!   (`sse`, `websocket`) on the operation; plain HTTP omits the extension.
//! - The rust-axum adapter reports an axum `.fallback(...)` /
//!   `.fallback_service(...)` catch-all route under the literal path `/*`
//!   with transport `static_fallback`, but assembly places it in a top-level
//!   `x-static-fallback` extension object (method, path, transport, and the
//!   operation fields), never under `paths["/*"]`. Its evidence pointer is
//!   `/x-static-fallback` with children such as `/x-static-fallback/responses/200`.
//!
//! # Canonical JSON Pointers and the evidence sidecar
//!
//! Sidecar keys are the canonical RFC 6901 spellings defined by
//! [`crate::io::pointer`]: `/components/schemas/{name}` (plus
//! `/description`, `/properties/{property}`, `/items`),
//! `/components/securitySchemes/{name}`, and `/paths/{METHOD} {path}` with the
//! operation key escaped as one token (for example
//! `/paths/POST ~1api~1runs`) plus `/parameters/{index}`, `/requestBody`,
//! `/responses/{status}`, `/responses/{status}/headers/{header}`,
//! `/security`, `/summary`, and `/description`. Inline request/response
//! object fields extend the route scheme with `/properties/{property}` (and
//! nested `/properties/...` / `/items`) beneath `/requestBody` or
//! `/responses/{status}`.
//!
//! The default `evidence.json` shape is:
//!
//! ```json
//! {
//!   "openapi": "3.1.0",
//!   "format_version": "1.2",
//!   "$schema": "https://vimanam.dev/nasca/schemas/evidence-v1.schema.json",
//!   "elements": {
//!     "/components/schemas/RunSummary": {
//!       "evidence": "static",
//!       "citation": {
//!         "file": "sim/src/domain.rs",
//!         "start_line": 120,
//!         "end_line": 132
//!       },
//!       "depends_on": [
//!         {
//!           "file": "sim/src/domain.rs",
//!           "start_line": 98,
//!           "end_line": 101,
//!           "kind": "type_definition",
//!           "name": "RunId"
//!         }
//!       ]
//!     }
//!   }
//! }
//! ```
//!
//! When [`EmitInput::with_provenance`] is supplied, the sidecar also carries
//! an optional top-level `"provenance"` object:
//!
//! ```json
//! {
//!   "openapi": "3.1.0",
//!   "format_version": "1.2",
//!   "$schema": "https://vimanam.dev/nasca/schemas/evidence-v1.schema.json",
//!   "provenance": {
//!     "commit": "<git-sha>",
//!     "nasca_version": "0.1.0",
//!     "generated_at": "2026-12-17T04:00:21Z"
//!   },
//!   "elements": {}
//! }
//! ```
//!
//! Without provenance the key is omitted, so callers that do not provide it
//! get the same shape minus `provenance`. Given the same input values,
//! [`emit`] is pure and deterministic; `generated_at` is supplied by the
//! caller.
//!
//! - `elements` is a map keyed by canonical pointer, sorted lexicographically.
//! - `evidence` is [`Evidence::as_str`]: `inferred`, `cited`, `static`, or
//!   `observed:<count>` (the oracle/`Evidence` spelling, e.g. `observed:3`).
//! - `citation` is present when the element carries verified provenance and
//!   contains the `file:line` range (`file`, `start_line`, `end_line`); the
//!   source snippet is intentionally omitted from the sidecar.
//! - `examples`, when there are any, says where each captured example comes from
//!   (issue #148). Its `evidence` is [`OBSERVED_EXAMPLE`], which is no grade.
//! - Every emitted element gets an entry: schema declarations, properties,
//!   nested fields, array items, descriptions, operations, parameters,
//!   request bodies, responses/status codes, headers, security requirements,
//!   and lifted security schemes. Descriptions are `inferred` and are only
//!   emitted because their verified parent was emitted.
//!
//! # Format versioning and the JSON Schema
//!
//! [`EVIDENCE_FORMAT_VERSION`] (`MAJOR.MINOR`) versions the sidecar format
//! and [`EVIDENCE_SCHEMA_URL`] is the stable URL of its published JSON Schema
//! (`schemas/evidence-v1.schema.json` in the repository, Draft 2020-12).
//! Additive changes bump the minor version and update the schema in place;
//! breaking changes bump the major version and publish a new
//! `evidence-v{N}.schema.json` with a new `$id`.
//!
//! The typed emitter is the source of truth for the format. At runtime,
//! [`render_evidence_json`] performs cheap structural sanity checks (pointer
//! starts with `/`, non-empty citation file, `start_line >= 1`,
//! `end_line >= start_line`, `observed:N` with `N >= 1`) and fails closed with
//! [`EmitError::InvalidSidecarEntry`]; full JSON Schema validation lives in the
//! test suite (`tests/evidence_schema.rs`) behind the `jsonschema`
//! dev-dependency, so the crate takes on no validation dependency at runtime.
//!
//! Evidence supplied through [`PointerEvidence`] is joined with the
//! fragment-derived grade using [`crate::core::evidence::merge_evidence`]
//! (for example a probe-confirmed `Observed(3)` upgrades `cited`), and its
//! citation replaces the fragment citation when present. Admissibility is
//! checked per supplied entry **before** merging (filter-first, mirroring
//! [`crate::core::merge::assemble_spec`]): an inadmissible entry is never
//! laundered by an admissible duplicate for the same pointer. Any
//! inadmissible entry for an emitted pointer is rejected with
//! [`EmitError::InadmissibleEvidence`] naming that entry's grade.
//!
//! # `--inline-evidence`
//!
//! By default `openapi.yaml` is clean and all provenance lives in
//! `evidence.json`. With [`EmitInput::with_inline_evidence`] the same entry is
//! attached as an `x-evidence` extension on every emitted object. Scalar and
//! array fields that cannot host their own extension (`summary`, `description`,
//! and the operation `security` array) are recorded under the owning object's
//! `x-evidence.children` map keyed by their last pointer token. The sidecar
//! JSON is still produced by [`emit`] so callers can choose whether to write
//! it.
//!
//! # Security schemes
//!
//! Verified route `security` requirements are lifted into
//! `components.securitySchemes` keyed by the scheme name and referenced from
//! each operation as `security: [{ <name>: [] }]`:
//!
//! - `bearer` -> `{type: http, scheme: bearer}`
//! - `basic` -> `{type: http, scheme: basic}`
//! - `digest` -> `{type: http, scheme: digest}`
//! - `api_key` -> `{type: apiKey, in: header, name: <header name>}`, where the
//!   header name is the route draft's optional `header_name` when present and
//!   otherwise falls back to the scheme `name` (the component key)
//! - `oauth2` -> `{type: oauth2, flows: {}}`
//! - `openIdConnect` -> `{type: openIdConnect, openIdConnectUrl: ""}`
//!   (`DraftFragment` carries no discovery URL yet; the empty relative URI is
//!   structurally valid OpenAPI 3.1)
//!
//! # Deterministic output
//!
//! Paths are sorted lexicographically, methods use the contract order
//! `GET, POST, PUT, PATCH, DELETE, HEAD, OPTIONS`, schemas and security
//! schemes are sorted by name, object fields are emitted in a fixed order,
//! and sidecar keys are sorted. Strings are emitted as double-quoted YAML
//! scalars using JSON-compatible escaping plus `\u00XX` escapes for the
//! YAML-forbidden control characters DEL (0x7F) and C1 (0x80–0x9F), so paths
//! with `{}`/`:`/`~`, quotes, newlines, and control characters in
//! descriptions, summaries, header names, and citation file names are always
//! valid YAML.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::core::constraint;
use crate::core::dependency::Dependency;
use crate::core::discovery::{Method, Transport};
use crate::core::evidence::{
    ElementKind, Evidence, Example, Origin, is_admissible, merge_evidence,
};
use crate::core::fragment::{
    Citation, Cited, Constraints, EnumValue, FragmentError, ParameterDraft, ParameterLocation,
    PropertyDraft, RequestBodyDraft, ResponseDraft, RouteFragment, SchemaFragment, SchemaType,
    SecurityDraft, SourceKind,
};
use crate::core::path_template::normalize_path_template;
use crate::examples::HiddenValue;
use crate::io::citation_reader::{MAX_SPAN_LINE_DIFF, VerifiedElement};
pub use crate::io::pointer::security_scheme_pointer;
use crate::io::pointer::{
    append_token, enum_value_pointer, escape_token, is_static_fallback_route, route_pointer,
    schema_pointer, static_fallback_pointer,
};

/// One verified evidence entry keyed by its canonical JSON Pointer.
///
/// Callers supply entries from the citation gate (or probe upgrades) and the
/// emitter joins them with the fragment-derived evidence. Entries for pointers
/// that are not emitted are ignored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointerEvidence {
    /// Canonical RFC 6901 pointer spelling (see [`crate::io::pointer`]).
    pub pointer: String,
    /// Verified evidence grade at this pointer.
    pub evidence: Evidence,
    /// Verified citation provenance, when the element carries one.
    pub citation: Option<Citation>,
    /// Source dependencies beyond the citation that the claim relies on
    /// (issue #103), sorted and deduplicated.
    pub depends_on: Vec<Dependency>,
}

impl PointerEvidence {
    /// Construct a pointer evidence entry without citation provenance.
    #[must_use]
    pub fn new(pointer: impl Into<String>, evidence: Evidence) -> Self {
        Self {
            pointer: pointer.into(),
            evidence,
            citation: None,
            depends_on: Vec::new(),
        }
    }

    /// Attach verified citation provenance.
    #[must_use]
    pub fn with_citation(mut self, citation: Citation) -> Self {
        self.citation = Some(citation);
        self
    }

    /// Attach the element's declared dependency set.
    #[must_use]
    pub fn with_dependencies(mut self, depends_on: impl IntoIterator<Item = Dependency>) -> Self {
        self.depends_on = depends_on.into_iter().collect();
        self.depends_on.sort();
        self.depends_on.dedup();
        self
    }
}

impl From<&VerifiedElement> for PointerEvidence {
    fn from(element: &VerifiedElement) -> Self {
        Self {
            pointer: element.pointer.clone(),
            evidence: element.evidence,
            citation: element.citation.clone(),
            depends_on: Vec::new(),
        }
    }
}

/// A verified security scheme lifted into `components.securitySchemes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityScheme {
    /// Component key (`components.securitySchemes.<name>`).
    pub name: String,
    /// Contract spelling: `bearer`, `api_key`, `basic`, `digest`, `oauth2`,
    /// or `openIdConnect`.
    pub scheme: String,
    /// Optional `apiKey` header name override. When absent, `api_key` schemes
    /// emit [`Self::name`] as the OpenAPI `name` (header name).
    pub header_name: Option<String>,
    /// Verified auth guard/middleware citation.
    pub citation: Citation,
}

impl SecurityScheme {
    /// Construct a security scheme from its component name, contract spelling,
    /// and citation (no header-name override).
    #[must_use]
    pub fn new(name: impl Into<String>, scheme: impl Into<String>, citation: Citation) -> Self {
        Self {
            name: name.into(),
            scheme: scheme.into(),
            header_name: None,
            citation,
        }
    }

    /// Override the `apiKey` header name emitted for this scheme.
    #[must_use]
    pub fn with_header_name(mut self, header_name: impl Into<String>) -> Self {
        self.header_name = Some(header_name.into());
        self
    }

    /// Lift a verified route [`SecurityDraft`].
    #[must_use]
    pub fn from_draft(draft: &SecurityDraft) -> Self {
        Self {
            name: draft.name.clone(),
            scheme: draft.scheme.clone(),
            header_name: draft.header_name.clone(),
            citation: draft.citation.clone(),
        }
    }
}

/// Provenance recorded at the top level of `evidence.json`.
///
/// `commit` is the git SHA of the working tree that was verified/assembled
/// (empty outside a git repository), `nasca_version` is the crate version,
/// and `generated_at` is the fixed-width UTC timestamp of the assembly run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct EvidenceProvenance {
    /// Git commit SHA at assembly time (empty when unavailable).
    pub commit: String,
    /// Nasca version that assembled the sidecar.
    pub nasca_version: String,
    /// Assembly timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    pub generated_at: String,
}

/// Input to [`emit`]: verified fragments, verified pointer evidence, and
/// emission options.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EmitInput<'a> {
    /// Verified shared schema fragments (`components.schemas`).
    pub schemas: &'a [SchemaFragment],
    /// Verified route fragments (`paths`).
    pub routes: &'a [RouteFragment],
    /// Verified pointer evidence entries from the citation gate / probes.
    pub evidence: &'a [PointerEvidence],
    /// Extra security schemes to lift alongside route-declared requirements.
    pub security_schemes: &'a [SecurityScheme],
    /// OpenAPI `servers[].url` entries (empty omits the `servers` block).
    pub servers: Vec<String>,
    /// OpenAPI `info.title` (defaults to `"Nasca API"`).
    pub title: Option<String>,
    /// OpenAPI `info.version` (defaults to `"0.1.0"`).
    pub version: Option<String>,
    /// Attach `x-evidence` extensions to the emitted YAML.
    pub inline_evidence: bool,
    /// Canonical pointers whose schema type should be emitted as a JSON Schema
    /// 2020-12 nullable type array (`["<type>", "null"]`).
    pub nullable_pointers: BTreeSet<String>,
    /// Top-level provenance for `evidence.json` (omitted when `None`).
    pub provenance: Option<EvidenceProvenance>,
    /// Captured examples that were let through (issue #148).
    pub examples: &'a [Example],
}

impl<'a> EmitInput<'a> {
    /// Construct emitter input from verified schemas, routes, and pointer
    /// evidence with default options.
    #[must_use]
    pub fn new(
        schemas: &'a [SchemaFragment],
        routes: &'a [RouteFragment],
        evidence: &'a [PointerEvidence],
    ) -> Self {
        Self {
            schemas,
            routes,
            evidence,
            ..Self::default()
        }
    }

    /// Supply extra security schemes to lift.
    #[must_use]
    pub fn with_security_schemes(mut self, security_schemes: &'a [SecurityScheme]) -> Self {
        self.security_schemes = security_schemes;
        self
    }

    /// Supply OpenAPI `servers[].url` entries (relative URLs and non-HTTP(S)
    /// schemes are rejected at emission time).
    #[must_use]
    pub fn with_servers<I, S>(mut self, servers: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.servers = servers.into_iter().map(Into::into).collect();
        self
    }

    /// Set `info.title`.
    #[must_use]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Set `info.version`.
    #[must_use]
    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = Some(version.into());
        self
    }

    /// Enable or disable inline `x-evidence` extensions.
    #[must_use]
    pub fn with_inline_evidence(mut self, inline_evidence: bool) -> Self {
        self.inline_evidence = inline_evidence;
        self
    }

    /// Mark canonical pointers as nullable (emitted as JSON Schema 2020-12
    /// type arrays).
    #[must_use]
    pub fn with_nullable_pointers<I, S>(mut self, pointers: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.nullable_pointers = pointers.into_iter().map(Into::into).collect();
        self
    }

    /// Set top-level `evidence.json` provenance.
    #[must_use]
    pub fn with_provenance(mut self, provenance: EvidenceProvenance) -> Self {
        self.provenance = Some(provenance);
        self
    }

    /// Show captured examples under the responses they are for.
    #[must_use]
    pub fn with_examples(mut self, examples: &'a [Example]) -> Self {
        self.examples = examples;
        self
    }
}

/// Rendered OpenAPI YAML and its JSON Pointer–indexed evidence sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmitOutput {
    /// OpenAPI 3.1.0 YAML with a trailing newline.
    pub yaml: String,
    /// Pretty-printed `evidence.json` document with a trailing newline.
    pub evidence_json: String,
}

/// Failure of OpenAPI emission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmitError {
    /// A fragment failed contract validation.
    Fragment(FragmentError),
    /// A route `schema_ref` names a schema not present in `components.schemas`.
    DanglingRef {
        /// Canonical pointer of the referencing element.
        pointer: String,
        /// Missing schema name.
        target: String,
    },
    /// Two schema fragments declare the same component name.
    DuplicateSchema {
        /// Duplicated schema name.
        name: String,
    },
    /// Two route fragments declare the same method and path.
    DuplicateOperation {
        /// HTTP method.
        method: String,
        /// Route path.
        path: String,
    },
    /// Two emitted elements claimed the same canonical pointer.
    DuplicatePointer {
        /// Colliding canonical pointer.
        pointer: String,
    },
    /// Evidence is inadmissible for the element (structural `inferred` or
    /// `observed:0`).
    InadmissibleEvidence {
        /// Canonical pointer of the element.
        pointer: String,
        /// Rejected evidence grade.
        evidence: Evidence,
    },
    /// A recorded `evidence.json` entry violated a structural invariant of
    /// the published sidecar schema (for example a citation whose
    /// `end_line` precedes its `start_line`).
    InvalidSidecarEntry {
        /// Canonical pointer of the offending entry.
        pointer: String,
        /// Human-readable reason.
        reason: String,
    },
    /// One scheme name was declared with two different scheme spellings.
    ConflictingSecurityScheme {
        /// Conflicting component name.
        name: String,
    },
    /// A security scheme spelling is outside the contract vocabulary.
    InvalidSecurityScheme {
        /// Component name.
        name: String,
        /// Rejected scheme spelling.
        scheme: String,
    },
    /// An `api_key` security scheme carried a blank header name.
    InvalidHeaderName {
        /// Component name.
        name: String,
    },
    /// A `servers[].url` entry is not an absolute HTTP(S) URL.
    InvalidServerUrl {
        /// Rejected URL text.
        url: String,
        /// Human-readable reason.
        reason: String,
    },
    /// A route path still uses framework path syntax or a form OpenAPI cannot
    /// express (wildcard/catch-all, optional segment).
    UnsupportedPathTemplate {
        /// Canonical pointer of the operation.
        pointer: String,
        /// The unexpressible path.
        path: String,
        /// The reported forms with their reasons.
        forms: Vec<String>,
    },
    /// A route path was not normalized before emission (`:id`,
    /// `{id:\d+}`, ...).
    UnnormalizedPath {
        /// Canonical pointer of the operation.
        pointer: String,
        /// The path as supplied.
        path: String,
        /// The OpenAPI template it normalizes to.
        normalized: String,
    },
    /// A path template variable has no matching `in: path` parameter, or an
    /// `in: path` parameter is undeclared or duplicated.
    PathParameterMismatch {
        /// Canonical pointer of the operation.
        pointer: String,
        /// The normalized path template.
        path: String,
        /// Template variables with no matching parameter.
        missing: Vec<String>,
        /// `in: path` parameter names the template does not declare.
        undeclared: Vec<String>,
        /// `in: path` parameter names declared more than once.
        duplicate: Vec<String>,
    },
}

impl fmt::Display for EmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fragment(err) => write!(f, "invalid fragment: {err}"),
            Self::DanglingRef { pointer, target } => {
                write!(f, "dangling $ref target {target:?} at {pointer}")
            }
            Self::DuplicateSchema { name } => write!(f, "duplicate schema fragment {name:?}"),
            Self::DuplicateOperation { method, path } => {
                write!(f, "duplicate route operation {method} {path}")
            }
            Self::DuplicatePointer { pointer } => {
                write!(f, "duplicate emitted element pointer {pointer:?}")
            }
            Self::InadmissibleEvidence { pointer, evidence } => write!(
                f,
                "inadmissible evidence {} at {pointer}",
                evidence.as_str()
            ),
            Self::InvalidSidecarEntry { pointer, reason } => {
                write!(f, "invalid evidence.json entry at {pointer:?}: {reason}")
            }
            Self::ConflictingSecurityScheme { name } => {
                write!(f, "conflicting security schemes for {name:?}")
            }
            Self::InvalidSecurityScheme { name, scheme } => {
                write!(f, "invalid security scheme {scheme:?} for {name:?}")
            }
            Self::InvalidHeaderName { name } => {
                write!(f, "blank api_key header name for security scheme {name:?}")
            }
            Self::InvalidServerUrl { url, reason } => {
                write!(f, "invalid server URL {url:?}: {reason}")
            }
            Self::UnsupportedPathTemplate {
                pointer,
                path,
                forms,
            } => write!(
                f,
                "unsupported path template {path:?} at {pointer}: {}",
                forms.join(", ")
            ),
            Self::UnnormalizedPath {
                pointer,
                path,
                normalized,
            } => write!(
                f,
                "path {path:?} at {pointer} is not normalized; emit {normalized:?}"
            ),
            Self::PathParameterMismatch {
                pointer,
                path,
                missing,
                undeclared,
                duplicate,
            } => {
                write!(f, "path parameter mismatch for {path:?} at {pointer}")?;
                if !missing.is_empty() {
                    write!(f, "; missing: {}", missing.join(", "))?;
                }
                if !undeclared.is_empty() {
                    write!(f, "; undeclared: {}", undeclared.join(", "))?;
                }
                if !duplicate.is_empty() {
                    write!(f, "; duplicate: {}", duplicate.join(", "))?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for EmitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Fragment(err) => Some(err),
            _ => None,
        }
    }
}

impl From<FragmentError> for EmitError {
    fn from(err: FragmentError) -> Self {
        Self::Fragment(err)
    }
}

/// Validate one OpenAPI `servers[].url` entry: it must be an absolute
/// HTTP or HTTPS URL with a host, with no whitespace or control characters.
///
/// The raw string is checked before parsing because WHATWG URL parsing strips
/// leading/trailing ASCII whitespace, removes tabs/newlines, and treats
/// extra slashes after `http:` as authority slashes (`http:///host`).
pub fn validate_server_url(url: &str) -> Result<(), String> {
    if let Some(ch) = url.chars().find(|ch| ch.is_whitespace() || ch.is_control()) {
        return Err(format!(
            "server URL must not contain whitespace or control characters (found {ch:?})"
        ));
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err("server URL must be an absolute http or https URL".to_owned());
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(format!(
            "unsupported scheme {scheme:?}: expected an absolute http or https URL"
        ));
    }
    if rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\') {
        return Err("server URL must include a host".to_owned());
    }
    let parsed = url::Url::parse(url).map_err(|err| err.to_string())?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(format!(
                "unsupported scheme {other:?}: expected an absolute http or https URL"
            ));
        }
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("server URL must include a host".to_owned());
    }
    Ok(())
}

/// JSON Schema 2020-12 `type` list for a schema type: appends `"null"` when
/// `nullable` (never emitting the OpenAPI 3.0 `nullable: true` keyword).
#[must_use]
pub fn json_schema_type_array(schema_type: SchemaType, nullable: bool) -> Vec<&'static str> {
    let mut types = vec![schema_type.as_str()];
    if nullable && schema_type != SchemaType::Null {
        types.push("null");
    }
    types
}

/// Emit OpenAPI 3.1.0 YAML and the `evidence.json` sidecar from verified
/// fragments, verified pointer evidence, and security schemes.
///
/// # Errors
///
/// Returns [`EmitError`] when a fragment is invalid, a `$ref` target is
/// missing, a duplicate schema/operation/pointer is declared, supplied
/// evidence is inadmissible, or security schemes conflict or use an unknown
/// spelling.
pub fn emit(input: &EmitInput<'_>) -> Result<EmitOutput, EmitError> {
    for schema in input.schemas {
        schema.validate()?;
    }
    for route in input.routes {
        route.validate()?;
    }
    for url in &input.servers {
        validate_server_url(url).map_err(|reason| EmitError::InvalidServerUrl {
            url: url.clone(),
            reason,
        })?;
    }

    let mut schema_names = BTreeSet::new();
    for schema in input.schemas {
        if !schema_names.insert(schema.name.clone()) {
            return Err(EmitError::DuplicateSchema {
                name: schema.name.clone(),
            });
        }
    }

    let schemes = collect_security_schemes(input.routes, input.security_schemes)?;
    let verified = merge_pointer_evidence(input.evidence);

    let mut emitter = Emitter {
        schema_names,
        verified,
        nullable: &input.nullable_pointers,
        inline_evidence: input.inline_evidence,
        entries: BTreeMap::new(),
        examples: input.examples,
        shown: Vec::new(),
    };

    let (paths, static_fallback) = emitter.build_paths(input.routes)?;

    let mut sorted_schemas: Vec<&SchemaFragment> = input.schemas.iter().collect();
    sorted_schemas.sort_by(|a, b| a.name.cmp(&b.name));
    let components = emitter.build_components(&sorted_schemas, &schemes)?;

    let title = input
        .title
        .clone()
        .unwrap_or_else(|| "Nasca API".to_owned());
    let version = input.version.clone().unwrap_or_else(|| "0.1.0".to_owned());
    let mut root = vec![
        ("openapi".to_owned(), Yaml::Str("3.1.0".to_owned())),
        (
            "info".to_owned(),
            Yaml::Map(vec![
                ("title".to_owned(), Yaml::Str(title)),
                ("version".to_owned(), Yaml::Str(version)),
            ]),
        ),
    ];
    if !input.servers.is_empty() {
        let servers = input
            .servers
            .iter()
            .map(|url| Yaml::Map(vec![("url".to_owned(), Yaml::Str(url.clone()))]))
            .collect();
        root.push(("servers".to_owned(), Yaml::Seq(servers)));
    }
    root.push(("paths".to_owned(), paths));
    if let Some(static_fallback) = static_fallback {
        root.push(("x-static-fallback".to_owned(), static_fallback));
    }
    if let Some(components) = components {
        root.push(("components".to_owned(), components));
    }

    let yaml = render_yaml(&Yaml::Map(root));
    let evidence_json =
        render_evidence_json(&emitter.entries, &emitter.shown, input.provenance.as_ref())?;
    Ok(EmitOutput {
        yaml,
        evidence_json,
    })
}

// ---------------------------------------------------------------------------
// Evidence aggregation and emission context
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct VerifiedAggregate {
    /// Every supplied evidence grade for this pointer, kept individually so
    /// each can be checked for admissibility before merging (filter-first,
    /// mirroring [`crate::core::merge::assemble_spec`]): an inadmissible
    /// entry is never absorbed by an admissible duplicate for the same
    /// pointer.
    grades: Vec<Evidence>,
    /// Minimum supplied citation across the entries.
    citation: Option<Citation>,
    /// Union of supplied dependencies across the entries.
    dependencies: BTreeSet<Dependency>,
}

#[derive(Debug, Clone)]
struct RecordedEntry {
    evidence: Evidence,
    citation: Option<Citation>,
    depends_on: Vec<Dependency>,
}

/// Deterministic HTTP reason phrase for a response status key, used as the
/// default `description` when a draft carries none. Exact codes use their
/// registered phrase; status range keys (`2XX`) and any other three-character
/// code fall back to the phrase for their class.
#[must_use]
pub fn status_reason_phrase(status: &str) -> &'static str {
    match status {
        "200" => "OK",
        "201" => "Created",
        "202" => "Accepted",
        "204" => "No Content",
        "301" => "Moved Permanently",
        "302" => "Found",
        "304" => "Not Modified",
        "400" => "Bad Request",
        "401" => "Unauthorized",
        "403" => "Forbidden",
        "404" => "Not Found",
        "405" => "Method Not Allowed",
        "409" => "Conflict",
        "410" => "Gone",
        "412" => "Precondition Failed",
        "413" => "Content Too Large",
        "415" => "Unsupported Media Type",
        "418" => "I'm a teapot",
        "422" => "Unprocessable Content",
        "429" => "Too Many Requests",
        "500" => "Internal Server Error",
        "501" => "Not Implemented",
        "502" => "Bad Gateway",
        "503" => "Service Unavailable",
        "504" => "Gateway Timeout",
        "default" => "Default response",
        other => status_class_phrase(other).unwrap_or("Response"),
    }
}

/// Class phrase for a three-character status key whose first byte selects the
/// class: a numeric code (`599`, `100`) or a range (`2XX`). Anything else is
/// `None` and callers fall back to the generic `Response` phrase.
fn status_class_phrase(status: &str) -> Option<&'static str> {
    let bytes = status.as_bytes();
    if bytes.len() != 3
        || !bytes[1..]
            .iter()
            .all(|byte| byte.is_ascii_digit() || *byte == b'X')
    {
        return None;
    }
    match bytes[0] {
        b'1' => Some("Informational"),
        b'2' => Some("Successful"),
        b'3' => Some("Redirection"),
        b'4' => Some("Client Error"),
        b'5' => Some("Server Error"),
        _ => None,
    }
}

fn citation_key(citation: &Citation) -> (&str, u32, u32) {
    (&citation.file, citation.start_line, citation.end_line)
}

fn min_citation(a: Option<Citation>, b: Option<Citation>) -> Option<Citation> {
    match (a, b) {
        (None, other) | (other, None) => other,
        (Some(a), Some(b)) => {
            if citation_key(&a) <= citation_key(&b) {
                Some(a)
            } else {
                Some(b)
            }
        }
    }
}

fn merge_pointer_evidence(evidence: &[PointerEvidence]) -> BTreeMap<String, VerifiedAggregate> {
    let mut merged: BTreeMap<String, VerifiedAggregate> = BTreeMap::new();
    for entry in evidence {
        let aggregate = merged
            .entry(entry.pointer.clone())
            .or_insert_with(|| VerifiedAggregate {
                grades: Vec::new(),
                citation: None,
                dependencies: BTreeSet::new(),
            });
        aggregate.grades.push(entry.evidence);
        aggregate.citation = min_citation(aggregate.citation.take(), entry.citation.clone());
        aggregate
            .dependencies
            .extend(entry.depends_on.iter().cloned());
    }
    merged
}

fn collect_security_schemes(
    routes: &[RouteFragment],
    extra: &[SecurityScheme],
) -> Result<BTreeMap<String, SecurityScheme>, EmitError> {
    let mut schemes: BTreeMap<String, SecurityScheme> = BTreeMap::new();
    let from_routes = routes
        .iter()
        .filter_map(|route| route.security.as_ref())
        .map(SecurityScheme::from_draft);
    for scheme in from_routes.chain(extra.iter().cloned()) {
        if let Some(header_name) = scheme.header_name.as_ref()
            && header_name.trim().is_empty()
        {
            return Err(EmitError::InvalidHeaderName {
                name: scheme.name.clone(),
            });
        }
        match schemes.get(&scheme.name) {
            Some(existing) => {
                if existing.scheme != scheme.scheme || existing.header_name != scheme.header_name {
                    return Err(EmitError::ConflictingSecurityScheme {
                        name: scheme.name.clone(),
                    });
                }
                if citation_key(&scheme.citation) < citation_key(&existing.citation) {
                    schemes.insert(scheme.name.clone(), scheme);
                }
            }
            None => {
                schemes.insert(scheme.name.clone(), scheme);
            }
        }
    }
    for scheme in schemes.values() {
        if !SecurityDraft::SCHEMES.contains(&scheme.scheme.as_str()) {
            return Err(EmitError::InvalidSecurityScheme {
                name: scheme.name.clone(),
                scheme: scheme.scheme.clone(),
            });
        }
    }
    Ok(schemes)
}

struct Emitter<'a> {
    schema_names: BTreeSet<String>,
    verified: BTreeMap<String, VerifiedAggregate>,
    nullable: &'a BTreeSet<String>,
    inline_evidence: bool,
    entries: BTreeMap<String, RecordedEntry>,
    examples: &'a [Example],
    /// The examples that the document has.
    shown: Vec<&'a Example>,
}

impl<'a> Emitter<'a> {
    fn record(
        &mut self,
        pointer: &str,
        structural: bool,
        default_evidence: Evidence,
        default_citation: Option<&Citation>,
    ) -> Result<(), EmitError> {
        let check_kind = if structural {
            ElementKind::Operation
        } else {
            ElementKind::Description
        };
        if !is_admissible(check_kind, default_evidence) {
            return Err(EmitError::InadmissibleEvidence {
                pointer: pointer.to_owned(),
                evidence: default_evidence,
            });
        }
        let mut evidence = default_evidence;
        let mut citation = default_citation.cloned();
        let mut depends_on = Vec::new();
        if let Some(verified) = self.verified.get(pointer) {
            // Filter-first admissibility, mirroring `core::merge::assemble_spec`:
            // every supplied entry is checked individually before any merging,
            // so an inadmissible `Inferred` or `Observed(0)` entry is rejected
            // on its own even when an admissible duplicate exists, and it never
            // silently poisons (or is laundered by) the valid grade.
            for grade in &verified.grades {
                if !is_admissible(check_kind, *grade) {
                    return Err(EmitError::InadmissibleEvidence {
                        pointer: pointer.to_owned(),
                        evidence: *grade,
                    });
                }
            }
            for grade in &verified.grades {
                evidence = merge_evidence(evidence, *grade);
            }
            if let Some(verified_citation) = &verified.citation {
                citation = Some(verified_citation.clone());
            }
            depends_on = verified.dependencies.iter().cloned().collect();
        }
        if self.entries.contains_key(pointer) {
            return Err(EmitError::DuplicatePointer {
                pointer: pointer.to_owned(),
            });
        }
        self.entries.insert(
            pointer.to_owned(),
            RecordedEntry {
                evidence,
                citation,
                depends_on,
            },
        );
        Ok(())
    }

    fn record_structural(
        &mut self,
        pointer: &str,
        default_evidence: Evidence,
        citation: &Citation,
    ) -> Result<(), EmitError> {
        self.record(pointer, true, default_evidence, Some(citation))
    }

    fn record_description(&mut self, pointer: &str) -> Result<(), EmitError> {
        self.record(pointer, false, Evidence::Inferred, None)
    }

    fn attach_inline_evidence(
        &self,
        entries: &mut Vec<(String, Yaml)>,
        pointer: &str,
        children: &[(String, String)],
    ) {
        if !self.inline_evidence {
            return;
        }
        let Some(own) = self.entries.get(pointer) else {
            return;
        };
        let mut extension = vec![("evidence".to_owned(), Yaml::Str(own.evidence.as_str()))];
        if let Some(citation) = &own.citation {
            extension.push(("citation".to_owned(), citation_yaml(citation)));
        }
        if !own.depends_on.is_empty() {
            extension.push(("depends_on".to_owned(), dependencies_yaml(&own.depends_on)));
        }
        let mut child_entries = Vec::new();
        for (key, child_pointer) in children {
            if let Some(child) = self.entries.get(child_pointer) {
                let mut child_entry =
                    vec![("evidence".to_owned(), Yaml::Str(child.evidence.as_str()))];
                if let Some(citation) = &child.citation {
                    child_entry.push(("citation".to_owned(), citation_yaml(citation)));
                }
                if !child.depends_on.is_empty() {
                    child_entry.push((
                        "depends_on".to_owned(),
                        dependencies_yaml(&child.depends_on),
                    ));
                }
                child_entries.push((key.clone(), Yaml::Map(child_entry)));
            }
        }
        if !child_entries.is_empty() {
            extension.push(("children".to_owned(), Yaml::Map(child_entries)));
        }
        entries.push(("x-evidence".to_owned(), Yaml::Map(extension)));
    }

    fn type_yaml(&self, pointer: &str, schema_type: SchemaType) -> Yaml {
        let types = json_schema_type_array(schema_type, self.nullable.contains(pointer));
        if types.len() == 1 {
            Yaml::Str(types[0].to_owned())
        } else {
            Yaml::FlowSeq(
                types
                    .into_iter()
                    .map(|name| Yaml::Str(name.to_owned()))
                    .collect(),
            )
        }
    }

    /// Write the allowed values, the pattern and the bounds of the element at
    /// `pointer`, and return the pointer of each for the inline evidence.
    fn build_constraints(
        &mut self,
        pointer: &str,
        constraints: &Constraints,
        pattern: Option<&Cited<String>>,
        default_evidence: Evidence,
        entries: &mut Vec<(String, Yaml)>,
    ) -> Result<Vec<(String, String)>, EmitError> {
        let mut children = Vec::new();
        for (index, value) in constraints.values.iter().enumerate() {
            let child = enum_value_pointer(pointer, index);
            self.record_structural(&child, default_evidence, &value.citation)?;
            children.push((format!("enum/{index}"), child));
        }
        let nullable = self.nullable.contains(pointer);
        let values = constraint::written(nullable, &constraints.values);
        if !values.is_empty() {
            let values = values.into_iter().map(|value| match value {
                Some(value) => match value.value {
                    EnumValue::Text(value) => Yaml::Str(value),
                    EnumValue::Number(value) => Yaml::Number(value),
                },
                None => Yaml::Null,
            });
            entries.push(("enum".to_owned(), Yaml::Seq(values.collect())));
        }
        if let Some(pattern) = pattern {
            let child = append_token(pointer, "pattern");
            self.record_structural(&child, default_evidence, &pattern.citation)?;
            entries.push(("pattern".to_owned(), Yaml::Str(pattern.value.clone())));
            children.push(("pattern".to_owned(), child));
        }
        for (bound, value) in constraints.bounds() {
            let child = append_token(pointer, bound.keyword());
            self.record_structural(&child, default_evidence, &value.citation)?;
            entries.push((
                bound.keyword().to_owned(),
                Yaml::Number(value.value.clone()),
            ));
            children.push((bound.keyword().to_owned(), child));
        }
        Ok(children)
    }

    fn check_schema_ref(&self, pointer: &str, target: &str) -> Result<(), EmitError> {
        if self.schema_names.contains(target) {
            Ok(())
        } else {
            Err(EmitError::DanglingRef {
                pointer: pointer.to_owned(),
                target: target.to_owned(),
            })
        }
    }

    fn build_paths(&mut self, routes: &[RouteFragment]) -> Result<(Yaml, Option<Yaml>), EmitError> {
        let mut grouped: BTreeMap<&str, Vec<&RouteFragment>> = BTreeMap::new();
        let mut static_fallback: Option<&RouteFragment> = None;
        for route in routes {
            if is_static_fallback_route(route) {
                if static_fallback.is_some() {
                    return Err(EmitError::DuplicateOperation {
                        method: route.method.as_str().to_owned(),
                        path: route.path.clone(),
                    });
                }
                static_fallback = Some(route);
            } else {
                grouped.entry(route.path.as_str()).or_default().push(route);
            }
        }
        let mut paths = Vec::new();
        for (path, mut path_routes) in grouped {
            path_routes.sort_by_key(|route| method_rank(route.method));
            for pair in path_routes.windows(2) {
                if pair[0].method == pair[1].method {
                    return Err(EmitError::DuplicateOperation {
                        method: pair[0].method.as_str().to_owned(),
                        path: path.to_owned(),
                    });
                }
            }
            let mut item = Vec::new();
            for route in path_routes {
                let method_key = route.method.as_str().to_ascii_lowercase();
                let pointer = route_pointer(route.method.as_str(), &route.path);
                item.push((method_key, self.build_route(route, &pointer, false)?));
            }
            paths.push((path.to_owned(), Yaml::Map(item)));
        }
        let static_fallback = match static_fallback {
            Some(route) => {
                let pointer = static_fallback_pointer();
                Some(self.build_route(route, &pointer, true)?)
            }
            None => None,
        };
        Ok((Yaml::Map(paths), static_fallback))
    }

    fn build_components(
        &mut self,
        schemas: &[&SchemaFragment],
        schemes: &BTreeMap<String, SecurityScheme>,
    ) -> Result<Option<Yaml>, EmitError> {
        if schemas.is_empty() && schemes.is_empty() {
            return Ok(None);
        }
        let mut components = Vec::new();
        if !schemas.is_empty() {
            let mut schema_entries = Vec::new();
            for schema in schemas {
                schema_entries.push((schema.name.clone(), self.build_schema(schema)?));
            }
            components.push(("schemas".to_owned(), Yaml::Map(schema_entries)));
        }
        if !schemes.is_empty() {
            let mut scheme_entries = Vec::new();
            for (name, scheme) in schemes {
                let pointer = security_scheme_pointer(name);
                self.record_structural(&pointer, Evidence::Cited, &scheme.citation)?;
                let mut scheme_object = match security_scheme_yaml(scheme)? {
                    Yaml::Map(entries) => entries,
                    _ => unreachable!("security_scheme_yaml always returns a mapping"),
                };
                self.attach_inline_evidence(&mut scheme_object, &pointer, &[]);
                scheme_entries.push((name.clone(), Yaml::Map(scheme_object)));
            }
            components.push(("securitySchemes".to_owned(), Yaml::Map(scheme_entries)));
        }
        Ok(Some(Yaml::Map(components)))
    }

    fn build_schema(&mut self, schema: &SchemaFragment) -> Result<Yaml, EmitError> {
        let pointer = schema_pointer(&schema.name);
        let default_evidence = schema_evidence(schema.source_kind);
        self.record_structural(&pointer, default_evidence, &schema.citation)?;
        let description_pointer = append_token(&pointer, "description");
        if schema.description.is_some() {
            self.record_description(&description_pointer)?;
        }

        let mut entries = vec![(
            "type".to_owned(),
            Yaml::Str(schema.schema_type.as_str().to_owned()),
        )];
        if let Some(description) = &schema.description {
            entries.push(("description".to_owned(), Yaml::Str(description.clone())));
        }
        let mut children = self.build_constraints(
            &pointer,
            &schema.constraints,
            None,
            Evidence::Cited,
            &mut entries,
        )?;
        children.insert(0, ("description".to_owned(), description_pointer));
        let required = required_properties(&schema.properties);
        if !required.is_empty() {
            entries.push(("required".to_owned(), Yaml::Seq(required)));
        }
        if !schema.properties.is_empty() {
            let props_ptr = append_token(&pointer, "properties");
            let mut properties = Vec::new();
            for (name, property) in &schema.properties {
                let prop_ptr = append_token(&props_ptr, name);
                properties.push((
                    name.clone(),
                    self.build_schema_node(&prop_ptr, property, default_evidence)?,
                ));
            }
            entries.push(("properties".to_owned(), Yaml::Map(properties)));
        }
        self.attach_inline_evidence(&mut entries, &pointer, &children);
        Ok(Yaml::Map(entries))
    }

    fn build_schema_node(
        &mut self,
        pointer: &str,
        property: &PropertyDraft,
        default_evidence: Evidence,
    ) -> Result<Yaml, EmitError> {
        self.record_structural(pointer, default_evidence, &property.citation)?;
        let description_pointer = append_token(pointer, "description");
        if property.description.is_some() {
            self.record_description(&description_pointer)?;
        }

        if let Some(target) = &property.schema_ref {
            self.check_schema_ref(pointer, target)?;
            return Ok(Yaml::Map(vec![(
                "$ref".to_owned(),
                Yaml::Str(format!("#/components/schemas/{}", escape_token(target))),
            )]));
        }
        let mut entries = vec![(
            "type".to_owned(),
            self.type_yaml(pointer, property.schema_type),
        )];
        if let Some(format) = &property.format {
            entries.push(("format".to_owned(), Yaml::Str(format.clone())));
        }
        if let Some(description) = &property.description {
            entries.push(("description".to_owned(), Yaml::Str(description.clone())));
        }
        let mut children = self.build_constraints(
            pointer,
            &property.constraints,
            property.pattern.as_deref(),
            Evidence::Cited,
            &mut entries,
        )?;
        children.insert(0, ("description".to_owned(), description_pointer));
        if property.schema_type == SchemaType::Object {
            let required = required_properties(&property.properties);
            if !required.is_empty() {
                entries.push(("required".to_owned(), Yaml::Seq(required)));
            }
            if !property.properties.is_empty() {
                let props_ptr = append_token(pointer, "properties");
                let mut properties = Vec::new();
                for (name, nested) in &property.properties {
                    let nested_ptr = append_token(&props_ptr, name);
                    properties.push((
                        name.clone(),
                        self.build_schema_node(&nested_ptr, nested, default_evidence)?,
                    ));
                }
                entries.push(("properties".to_owned(), Yaml::Map(properties)));
            }
        }
        if property.schema_type == SchemaType::Array
            && let Some(items) = &property.items
        {
            let items_ptr = append_token(pointer, "items");
            let items_yaml = self.build_schema_node(&items_ptr, items, default_evidence)?;
            entries.push(("items".to_owned(), items_yaml));
        }
        self.attach_inline_evidence(&mut entries, pointer, &children);
        Ok(Yaml::Map(entries))
    }

    /// Enforce that a non-fallback operation path is a normalized OpenAPI
    /// template whose `{name}` variables match exactly one `in: path`
    /// parameter each, with no undeclared or duplicated path parameters.
    fn validate_route_path(&self, route: &RouteFragment, pointer: &str) -> Result<(), EmitError> {
        let template = normalize_path_template(&route.path);
        if !template.is_expressible() {
            return Err(EmitError::UnsupportedPathTemplate {
                pointer: pointer.to_owned(),
                path: route.path.clone(),
                forms: template
                    .unsupported
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
            });
        }
        if template.path != route.path {
            return Err(EmitError::UnnormalizedPath {
                pointer: pointer.to_owned(),
                path: route.path.clone(),
                normalized: template.path,
            });
        }
        let mut declared: BTreeMap<&str, usize> = BTreeMap::new();
        for parameter in &route.parameters {
            if parameter.location == ParameterLocation::Path {
                *declared.entry(parameter.name.as_str()).or_default() += 1;
            }
        }
        let missing: Vec<String> = template
            .parameters
            .iter()
            .filter(|name| !declared.contains_key(name.as_str()))
            .cloned()
            .collect();
        let undeclared: Vec<String> = declared
            .keys()
            .filter(|name| !template.declares(name))
            .map(|name| (*name).to_owned())
            .collect();
        let duplicate: Vec<String> = declared
            .iter()
            .filter(|(_, count)| **count > 1)
            .map(|(name, _)| (*name).to_owned())
            .collect();
        if missing.is_empty() && undeclared.is_empty() && duplicate.is_empty() {
            Ok(())
        } else {
            Err(EmitError::PathParameterMismatch {
                pointer: pointer.to_owned(),
                path: route.path.clone(),
                missing,
                undeclared,
                duplicate,
            })
        }
    }

    fn build_route(
        &mut self,
        route: &RouteFragment,
        pointer: &str,
        static_fallback: bool,
    ) -> Result<Yaml, EmitError> {
        let pointer = pointer.to_owned();
        if !static_fallback {
            self.validate_route_path(route, &pointer)?;
        }
        self.record_structural(&pointer, Evidence::Cited, &route.operation_citation)?;
        let summary_pointer = append_token(&pointer, "summary");
        let description_pointer = append_token(&pointer, "description");
        let security_pointer = append_token(&pointer, "security");
        if route.summary.is_some() {
            self.record_description(&summary_pointer)?;
        }
        if route.description.is_some() {
            self.record_description(&description_pointer)?;
        }

        let mut entries = Vec::new();
        if static_fallback {
            entries.push((
                "method".to_owned(),
                Yaml::Str(route.method.as_str().to_owned()),
            ));
            entries.push(("path".to_owned(), Yaml::Str(route.path.clone())));
            entries.push((
                "transport".to_owned(),
                Yaml::Str(route.transport.as_str().to_owned()),
            ));
        }
        if let Some(summary) = &route.summary {
            entries.push(("summary".to_owned(), Yaml::Str(summary.clone())));
        }
        if let Some(description) = &route.description {
            entries.push(("description".to_owned(), Yaml::Str(description.clone())));
        }
        if let Some(operation_id) = &route.operation_id {
            entries.push(("operationId".to_owned(), Yaml::Str(operation_id.clone())));
        }
        if !route.parameters.is_empty() {
            let params_ptr = append_token(&pointer, "parameters");
            let mut parameters = Vec::new();
            for (index, parameter) in route.parameters.iter().enumerate() {
                let param_ptr = append_token(&params_ptr, &index.to_string());
                parameters.push(self.build_parameter(&param_ptr, parameter)?);
            }
            entries.push(("parameters".to_owned(), Yaml::Seq(parameters)));
        }
        if let Some(body) = &route.request_body {
            let body_ptr = append_token(&pointer, "requestBody");
            entries.push((
                "requestBody".to_owned(),
                self.build_request_body(&body_ptr, body)?,
            ));
        }
        let responses_ptr = append_token(&pointer, "responses");
        let mut responses = Vec::new();
        for (status, response) in &route.responses {
            let response_ptr = append_token(&responses_ptr, status);
            responses.push((
                status.clone(),
                self.build_response(&response_ptr, status, response)?,
            ));
        }
        entries.push(("responses".to_owned(), Yaml::Map(responses)));
        if let Some(security) = &route.security {
            self.record_structural(&security_pointer, Evidence::Cited, &security.citation)?;
            entries.push((
                "security".to_owned(),
                Yaml::Seq(vec![Yaml::Map(vec![(
                    security.name.clone(),
                    Yaml::Seq(Vec::new()),
                )])]),
            ));
        }
        if route.transport != Transport::Http && !static_fallback {
            entries.push((
                "x-transport".to_owned(),
                Yaml::Str(route.transport.as_str().to_owned()),
            ));
        }
        self.attach_inline_evidence(
            &mut entries,
            &pointer,
            &[
                ("summary".to_owned(), summary_pointer),
                ("description".to_owned(), description_pointer),
                ("security".to_owned(), security_pointer),
            ],
        );
        Ok(Yaml::Map(entries))
    }

    fn build_parameter(
        &mut self,
        pointer: &str,
        parameter: &ParameterDraft,
    ) -> Result<Yaml, EmitError> {
        self.record_structural(pointer, Evidence::Cited, &parameter.citation)?;
        let description_pointer = append_token(pointer, "description");
        if parameter.description.is_some() {
            self.record_description(&description_pointer)?;
        }
        let mut entries = vec![
            ("name".to_owned(), Yaml::Str(parameter.name.clone())),
            (
                "in".to_owned(),
                Yaml::Str(parameter.location.as_str().to_owned()),
            ),
            (
                "required".to_owned(),
                Yaml::Bool(parameter.required || parameter.location == ParameterLocation::Path),
            ),
        ];
        if let Some(description) = &parameter.description {
            entries.push(("description".to_owned(), Yaml::Str(description.clone())));
        }
        let mut schema = vec![(
            "type".to_owned(),
            self.type_yaml(pointer, parameter.schema_type),
        )];
        if let Some(format) = &parameter.format {
            schema.push(("format".to_owned(), Yaml::Str(format.clone())));
        }
        if let Some(pattern) = &parameter.pattern {
            schema.push(("pattern".to_owned(), Yaml::Str(pattern.clone())));
        }
        let mut children = self.build_constraints(
            pointer,
            &parameter.constraints,
            None,
            Evidence::Cited,
            &mut schema,
        )?;
        children.insert(0, ("description".to_owned(), description_pointer));
        entries.push(("schema".to_owned(), Yaml::Map(schema)));
        self.attach_inline_evidence(&mut entries, pointer, &children);
        Ok(Yaml::Map(entries))
    }

    fn build_request_body(
        &mut self,
        pointer: &str,
        body: &RequestBodyDraft,
    ) -> Result<Yaml, EmitError> {
        self.record_structural(pointer, Evidence::Cited, &body.citation)?;
        let description_pointer = append_token(pointer, "description");
        if body.description.is_some() {
            self.record_description(&description_pointer)?;
        }
        let schema =
            self.build_body_schema(pointer, body.schema_ref.as_deref(), &body.properties)?;
        let mut entries = Vec::new();
        if body.required {
            entries.push(("required".to_owned(), Yaml::Bool(true)));
        }
        if let Some(description) = &body.description {
            entries.push(("description".to_owned(), Yaml::Str(description.clone())));
        }
        entries.push((
            "content".to_owned(),
            Yaml::Map(vec![(
                body.content_type.clone(),
                Yaml::Map(vec![("schema".to_owned(), schema)]),
            )]),
        ));
        self.attach_inline_evidence(
            &mut entries,
            pointer,
            &[("description".to_owned(), description_pointer)],
        );
        Ok(Yaml::Map(entries))
    }

    fn build_response(
        &mut self,
        pointer: &str,
        status: &str,
        response: &ResponseDraft,
    ) -> Result<Yaml, EmitError> {
        self.record_structural(pointer, Evidence::Cited, &response.citation)?;
        let description_pointer = append_token(pointer, "description");
        if response.description.is_some() {
            self.record_description(&description_pointer)?;
        }
        // OpenAPI 3.1 requires a response `description` string; when the draft
        // carries none we emit the HTTP reason phrase for the status (for
        // example `"OK"` for 200) as a deterministic, non-inferred default.
        // The default is not an evidence element: only an explicitly drafted
        // description is recorded as `inferred`.
        let default_description = status_reason_phrase(status);
        let mut entries = vec![(
            "description".to_owned(),
            Yaml::Str(
                response
                    .description
                    .clone()
                    .unwrap_or_else(|| default_description.to_owned()),
            ),
        )];
        if !response.headers.is_empty() {
            let headers_ptr = append_token(pointer, "headers");
            let mut headers = Vec::new();
            for (name, header) in &response.headers {
                let header_ptr = append_token(&headers_ptr, name);
                headers.push((name.clone(), self.build_header(&header_ptr, header)?));
            }
            entries.push(("headers".to_owned(), Yaml::Map(headers)));
        }
        if response.has_schema() || response.content_type.is_some() {
            let media_type = response
                .content_type
                .clone()
                .unwrap_or_else(|| "application/json".to_owned());
            let mut media_value = if let Some(items) = &response.items {
                let items = self.build_schema_node(
                    &append_token(pointer, "items"),
                    items,
                    Evidence::Cited,
                )?;
                let schema = Yaml::Map(vec![
                    ("type".to_owned(), Yaml::Str("array".to_owned())),
                    ("items".to_owned(), items),
                ]);
                vec![("schema".to_owned(), schema)]
            } else if response.has_schema() {
                let schema = self.build_body_schema(
                    pointer,
                    response.schema_ref.as_deref(),
                    &response.properties,
                )?;
                vec![("schema".to_owned(), schema)]
            } else {
                Vec::new()
            };
            let examples = self.build_examples(pointer);
            if !examples.is_empty() {
                media_value.push(("examples".to_owned(), Yaml::Map(examples)));
            }
            entries.push((
                "content".to_owned(),
                Yaml::Map(vec![(media_type, Yaml::Map(media_value))]),
            ));
        }
        self.attach_inline_evidence(
            &mut entries,
            pointer,
            &[("description".to_owned(), description_pointer)],
        );
        Ok(Yaml::Map(entries))
    }

    /// The captured examples of a response, by the step that got them.
    fn build_examples(&mut self, pointer: &str) -> Vec<(String, Yaml)> {
        let examples: Vec<&'a Example> = self
            .examples
            .iter()
            .filter(|example| example.origin.pointer == pointer)
            .collect();
        self.shown.extend(&examples);
        examples
            .iter()
            .map(|example| {
                let value = json_yaml(&example.value.to_json());
                (
                    example.origin.step.clone(),
                    Yaml::Map(vec![("value".to_owned(), value)]),
                )
            })
            .collect()
    }

    fn build_header(&mut self, pointer: &str, header: &PropertyDraft) -> Result<Yaml, EmitError> {
        self.record_structural(pointer, Evidence::Cited, &header.citation)?;
        let description_pointer = append_token(pointer, "description");
        if header.description.is_some() {
            self.record_description(&description_pointer)?;
        }
        let mut entries = Vec::new();
        if let Some(description) = &header.description {
            entries.push(("description".to_owned(), Yaml::Str(description.clone())));
        }
        entries.push(("required".to_owned(), Yaml::Bool(header.required)));
        let (schema, mut children) = self.build_header_schema(pointer, header)?;
        children.insert(0, ("description".to_owned(), description_pointer));
        entries.push(("schema".to_owned(), schema));
        self.attach_inline_evidence(&mut entries, pointer, &children);
        Ok(Yaml::Map(entries))
    }

    fn build_header_schema(
        &mut self,
        pointer: &str,
        header: &PropertyDraft,
    ) -> Result<(Yaml, Vec<(String, String)>), EmitError> {
        let mut entries = vec![(
            "type".to_owned(),
            self.type_yaml(pointer, header.schema_type),
        )];
        if let Some(format) = &header.format {
            entries.push(("format".to_owned(), Yaml::Str(format.clone())));
        }
        let children = self.build_constraints(
            pointer,
            &header.constraints,
            header.pattern.as_deref(),
            Evidence::Cited,
            &mut entries,
        )?;
        if header.schema_type == SchemaType::Object {
            let required = required_properties(&header.properties);
            if !required.is_empty() {
                entries.push(("required".to_owned(), Yaml::Seq(required)));
            }
            if !header.properties.is_empty() {
                let props_ptr = append_token(pointer, "properties");
                let mut properties = Vec::new();
                for (name, nested) in &header.properties {
                    let nested_ptr = append_token(&props_ptr, name);
                    properties.push((
                        name.clone(),
                        self.build_schema_node(&nested_ptr, nested, Evidence::Cited)?,
                    ));
                }
                entries.push(("properties".to_owned(), Yaml::Map(properties)));
            }
        }
        if header.schema_type == SchemaType::Array
            && let Some(items) = &header.items
        {
            let items_ptr = append_token(pointer, "items");
            let items_yaml = self.build_schema_node(&items_ptr, items, Evidence::Cited)?;
            entries.push(("items".to_owned(), items_yaml));
        }
        Ok((Yaml::Map(entries), children))
    }

    fn build_body_schema(
        &mut self,
        pointer: &str,
        schema_ref: Option<&str>,
        properties: &BTreeMap<String, PropertyDraft>,
    ) -> Result<Yaml, EmitError> {
        if let Some(target) = schema_ref {
            self.check_schema_ref(pointer, target)?;
            return Ok(Yaml::Map(vec![(
                "$ref".to_owned(),
                Yaml::Str(format!("#/components/schemas/{}", escape_token(target))),
            )]));
        }
        let mut entries = vec![("type".to_owned(), Yaml::Str("object".to_owned()))];
        let required = required_properties(properties);
        if !required.is_empty() {
            entries.push(("required".to_owned(), Yaml::Seq(required)));
        }
        if !properties.is_empty() {
            let props_ptr = append_token(pointer, "properties");
            let mut property_entries = Vec::new();
            for (name, property) in properties {
                let prop_ptr = append_token(&props_ptr, name);
                property_entries.push((
                    name.clone(),
                    self.build_schema_node(&prop_ptr, property, Evidence::Cited)?,
                ));
            }
            entries.push(("properties".to_owned(), Yaml::Map(property_entries)));
        }
        Ok(Yaml::Map(entries))
    }
}

fn schema_evidence(source_kind: SourceKind) -> Evidence {
    match source_kind {
        SourceKind::DeterministicStatic => Evidence::Static,
        SourceKind::LlmDraft => Evidence::Cited,
    }
}

fn required_properties(properties: &BTreeMap<String, PropertyDraft>) -> Vec<Yaml> {
    properties
        .iter()
        .filter(|(_, property)| property.required)
        .map(|(name, _)| Yaml::Str(name.clone()))
        .collect()
}

const METHOD_ORDER: [Method; 7] = [
    Method::Get,
    Method::Post,
    Method::Put,
    Method::Patch,
    Method::Delete,
    Method::Head,
    Method::Options,
];

fn method_rank(method: Method) -> usize {
    METHOD_ORDER
        .iter()
        .position(|candidate| *candidate == method)
        .unwrap_or(METHOD_ORDER.len())
}

fn security_scheme_yaml(scheme: &SecurityScheme) -> Result<Yaml, EmitError> {
    let entries = match scheme.scheme.as_str() {
        "bearer" | "basic" | "digest" => vec![
            ("type".to_owned(), Yaml::Str("http".to_owned())),
            ("scheme".to_owned(), Yaml::Str(scheme.scheme.clone())),
        ],
        "api_key" => vec![
            ("type".to_owned(), Yaml::Str("apiKey".to_owned())),
            ("in".to_owned(), Yaml::Str("header".to_owned())),
            (
                "name".to_owned(),
                // The OpenAPI `name` is the header carrying the key: the
                // draft's explicit `header_name` when present, otherwise the
                // scheme component name (documented fallback).
                Yaml::Str(
                    scheme
                        .header_name
                        .clone()
                        .unwrap_or_else(|| scheme.name.clone()),
                ),
            ),
        ],
        "oauth2" => vec![
            ("type".to_owned(), Yaml::Str("oauth2".to_owned())),
            ("flows".to_owned(), Yaml::Map(Vec::new())),
        ],
        "openIdConnect" => vec![
            ("type".to_owned(), Yaml::Str("openIdConnect".to_owned())),
            ("openIdConnectUrl".to_owned(), Yaml::Str(String::new())),
        ],
        other => {
            return Err(EmitError::InvalidSecurityScheme {
                name: scheme.name.clone(),
                scheme: other.to_owned(),
            });
        }
    };
    Ok(Yaml::Map(entries))
}

fn citation_yaml(citation: &Citation) -> Yaml {
    Yaml::Map(vec![
        ("file".to_owned(), Yaml::Str(citation.file.clone())),
        (
            "start_line".to_owned(),
            Yaml::Int(i64::from(citation.start_line)),
        ),
        (
            "end_line".to_owned(),
            Yaml::Int(i64::from(citation.end_line)),
        ),
    ])
}

/// YAML mapping for one declared dependency, matching `$defs.dependency` in
/// the published evidence schema (optional fields omitted).
fn dependency_yaml(dependency: &Dependency) -> Yaml {
    let mut fields = vec![
        ("file".to_owned(), Yaml::Str(dependency.file.clone())),
        (
            "kind".to_owned(),
            Yaml::Str(dependency.kind.as_str().to_owned()),
        ),
    ];
    if let Some((start, end)) = dependency.span() {
        fields.push(("start_line".to_owned(), Yaml::Int(i64::from(start))));
        fields.push(("end_line".to_owned(), Yaml::Int(i64::from(end))));
    }
    if let Some(name) = &dependency.name {
        fields.push(("name".to_owned(), Yaml::Str(name.clone())));
    }
    Yaml::Map(fields)
}

fn dependencies_yaml(dependencies: &[Dependency]) -> Yaml {
    Yaml::Seq(dependencies.iter().map(dependency_yaml).collect())
}

// ---------------------------------------------------------------------------
// evidence.json
// ---------------------------------------------------------------------------

/// Format version of the `evidence.json` sidecar written by [`emit`].
///
/// `MAJOR.MINOR`: additive changes bump the minor version, breaking changes
/// bump the major version and publish a new schema document. Consumers should
/// accept any `1.x` document, check the major version, and ignore fields they
/// do not understand. The matching JSON Schema is
/// `schemas/evidence-v1.schema.json`, served at [`EVIDENCE_SCHEMA_URL`].
pub const EVIDENCE_FORMAT_VERSION: &str = "1.2";

/// Stable URL of the JSON Schema describing `evidence.json`.
///
/// The schema source is `schemas/evidence-v1.schema.json` in the repository;
/// the docs site serves it at this URL.
pub const EVIDENCE_SCHEMA_URL: &str = "https://vimanam.dev/nasca/schemas/evidence-v1.schema.json";

#[derive(Serialize)]
struct SidecarDocument<'a> {
    openapi: &'static str,
    format_version: &'static str,
    #[serde(rename = "$schema")]
    schema: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    provenance: Option<&'a EvidenceProvenance>,
    elements: BTreeMap<&'a str, SidecarElementJson>,
    /// Captured examples. They are no elements: they have no grade.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    examples: Vec<SidecarExampleJson<'a>>,
}

/// What says in `evidence.json` that a value was captured by a probe.
pub const OBSERVED_EXAMPLE: &str = "observed-example";

#[derive(Serialize)]
struct SidecarExampleJson<'a> {
    #[serde(flatten)]
    origin: &'a Origin,
    evidence: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    hidden: Vec<HiddenValue>,
}

#[derive(Serialize)]
struct SidecarElementJson {
    evidence: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    citation: Option<SidecarCitationJson>,
    /// Declared dependencies beyond the citation (issue #103). Snippets are
    /// omitted like citation snippets: the sidecar records `file:line`
    /// provenance only.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    depends_on: Vec<Dependency>,
}

#[derive(Serialize)]
struct SidecarCitationJson {
    file: String,
    start_line: u32,
    end_line: u32,
}

/// Cheap structural sanity check for one sidecar entry, mirroring the
/// invariants of `schemas/evidence-v1.schema.json` that can be violated by a
/// caller-built [`PointerEvidence`] citation. Full schema validation is
/// test-only; this keeps runtime output honest without a validation
/// dependency.
fn validate_sidecar_entry(pointer: &str, entry: &RecordedEntry) -> Result<(), EmitError> {
    let invalid = |reason: String| EmitError::InvalidSidecarEntry {
        pointer: pointer.to_owned(),
        reason,
    };
    if !pointer.starts_with('/') {
        return Err(invalid(
            "pointer must be an RFC 6901 pointer starting with '/'".to_owned(),
        ));
    }
    if entry.evidence == Evidence::Observed(0) {
        return Err(invalid(
            "observed evidence count must be at least 1".to_owned(),
        ));
    }
    for dependency in &entry.depends_on {
        if dependency.file.is_empty() {
            return Err(invalid("dependency file must not be empty".to_owned()));
        }
        if let Some((start, end)) = dependency.span()
            && (start < 1 || end < start)
        {
            return Err(invalid(format!(
                "dependency range {start}-{end} is invalid"
            )));
        }
    }
    if let Some(citation) = &entry.citation {
        if citation.file.is_empty() {
            return Err(invalid("citation file must not be empty".to_owned()));
        }
        if citation.start_line < 1 {
            return Err(invalid("citation start_line must be at least 1".to_owned()));
        }
        if citation.end_line < citation.start_line {
            return Err(invalid(format!(
                "citation end_line {} is before start_line {}",
                citation.end_line, citation.start_line
            )));
        }
        if citation.end_line - citation.start_line > MAX_SPAN_LINE_DIFF {
            return Err(invalid(format!(
                "citation spans {} lines; the cap is {} lines of difference",
                citation.end_line - citation.start_line,
                MAX_SPAN_LINE_DIFF
            )));
        }
    }
    let canonical_prefix = ["/paths", "/components", "/x-static-fallback"]
        .iter()
        .any(|prefix| pointer == *prefix || pointer.starts_with(&format!("{prefix}/")));
    if !canonical_prefix {
        return Err(invalid(
            "pointer must start with /paths, /components or /x-static-fallback".to_owned(),
        ));
    }
    Ok(())
}

fn render_evidence_json(
    entries: &BTreeMap<String, RecordedEntry>,
    shown: &[&Example],
    provenance: Option<&EvidenceProvenance>,
) -> Result<String, EmitError> {
    let mut elements = BTreeMap::new();
    for (pointer, entry) in entries {
        validate_sidecar_entry(pointer, entry)?;
        elements.insert(
            pointer.as_str(),
            SidecarElementJson {
                evidence: entry.evidence.as_str(),
                citation: entry.citation.as_ref().map(|citation| SidecarCitationJson {
                    file: citation.file.clone(),
                    start_line: citation.start_line,
                    end_line: citation.end_line,
                }),
                depends_on: entry
                    .depends_on
                    .iter()
                    .map(|dependency| {
                        let mut dependency = dependency.clone();
                        dependency.snippet = None;
                        dependency
                    })
                    .collect(),
            },
        );
    }
    let document = SidecarDocument {
        openapi: "3.1.0",
        format_version: EVIDENCE_FORMAT_VERSION,
        schema: EVIDENCE_SCHEMA_URL,
        provenance,
        elements,
        examples: shown
            .iter()
            .map(|example| SidecarExampleJson {
                origin: &example.origin,
                evidence: OBSERVED_EXAMPLE,
                hidden: example.hidden.iter().map(HiddenValue::of).collect(),
            })
            .collect(),
    };
    let mut json = serde_json::to_string_pretty(&document)
        .expect("serializing the evidence sidecar to JSON cannot fail");
    json.push('\n');
    Ok(json)
}

// ---------------------------------------------------------------------------
// Deterministic std-only YAML emitter
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Yaml {
    Bool(bool),
    Int(i64),
    Number(serde_json::Number),
    Null,
    Str(String),
    Seq(Vec<Yaml>),
    FlowSeq(Vec<Yaml>),
    Map(Vec<(String, Yaml)>),
}

fn json_yaml(value: &serde_json::Value) -> Yaml {
    match value {
        serde_json::Value::Null => Yaml::Null,
        serde_json::Value::Bool(value) => Yaml::Bool(*value),
        serde_json::Value::Number(value) => Yaml::Number(value.clone()),
        serde_json::Value::String(value) => Yaml::Str(value.clone()),
        serde_json::Value::Array(items) => Yaml::Seq(items.iter().map(json_yaml).collect()),
        serde_json::Value::Object(fields) => Yaml::Map(
            fields
                .iter()
                .map(|(name, value)| (name.clone(), json_yaml(value)))
                .collect(),
        ),
    }
}

fn render_yaml(root: &Yaml) -> String {
    let mut out = String::new();
    match root {
        Yaml::Map(entries) => render_map_entries(entries, 0, &mut out),
        Yaml::FlowSeq(items) => {
            out.push_str(&render_flow_seq(items));
            out.push('\n');
        }
        scalar => {
            out.push_str(&render_scalar(scalar));
            out.push('\n');
        }
    }
    out
}

fn push_indent(out: &mut String, indent: usize) {
    for _ in 0..indent {
        out.push(' ');
    }
}

fn render_map_entries(entries: &[(String, Yaml)], indent: usize, out: &mut String) {
    for (key, value) in entries {
        push_indent(out, indent);
        out.push_str(&render_key(key));
        out.push(':');
        render_after_colon(value, indent, out);
    }
}

fn render_after_colon(value: &Yaml, indent: usize, out: &mut String) {
    match value {
        Yaml::Map(entries) if entries.is_empty() => out.push_str(" {}\n"),
        Yaml::Seq(items) if items.is_empty() => out.push_str(" []\n"),
        Yaml::FlowSeq(items) => {
            out.push(' ');
            out.push_str(&render_flow_seq(items));
            out.push('\n');
        }
        Yaml::Map(entries) => {
            out.push('\n');
            render_map_entries(entries, indent + 2, out);
        }
        Yaml::Seq(items) => {
            out.push('\n');
            render_seq_items(items, indent + 2, out);
        }
        scalar => {
            out.push(' ');
            out.push_str(&render_scalar(scalar));
            out.push('\n');
        }
    }
}

fn render_seq_items(items: &[Yaml], indent: usize, out: &mut String) {
    for item in items {
        push_indent(out, indent);
        match item {
            Yaml::Map(entries) if entries.is_empty() => out.push_str("- {}\n"),
            Yaml::Seq(inner) if inner.is_empty() => out.push_str("- []\n"),
            Yaml::Map(entries) => {
                out.push_str("- ");
                let (first, rest) = entries.split_first().expect("map is non-empty");
                out.push_str(&render_key(&first.0));
                out.push(':');
                render_after_colon(&first.1, indent + 2, out);
                render_map_entries(rest, indent + 2, out);
            }
            Yaml::Seq(inner) => {
                out.push_str("-\n");
                render_seq_items(inner, indent + 2, out);
            }
            Yaml::FlowSeq(inner) => {
                out.push_str("- ");
                out.push_str(&render_flow_seq(inner));
                out.push('\n');
            }
            scalar => {
                out.push_str("- ");
                out.push_str(&render_scalar(scalar));
                out.push('\n');
            }
        }
    }
}

fn render_flow_seq(items: &[Yaml]) -> String {
    let mut out = String::from("[");
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(&render_scalar(item));
    }
    out.push(']');
    out
}

fn render_scalar(value: &Yaml) -> String {
    match value {
        Yaml::Bool(true) => "true".to_owned(),
        Yaml::Bool(false) => "false".to_owned(),
        Yaml::Int(number) => number.to_string(),
        Yaml::Number(number) => number.to_string(),
        Yaml::Null => "null".to_owned(),
        Yaml::Str(text) => quote_string(text),
        _ => unreachable!("render_scalar called on a collection"),
    }
}

fn render_key(key: &str) -> String {
    if is_plain_key(key) {
        key.to_owned()
    } else {
        quote_string(key)
    }
}

/// Quote a string as a YAML double-quoted scalar.
///
/// Escaping is JSON-compatible (`"`, `\`, the short escapes `\b`, `\f`, `\n`,
/// `\r`, `\t`, and `\u00XX` for the remaining C0 controls) plus `\u00XX` for
/// DEL (`0x7F`) and the C1 control block (`0x80..=0x9F`), which are forbidden
/// raw inside YAML double-quoted scalars. Every other character (including
/// non-ASCII text above `0x9F`) is emitted verbatim as UTF-8.
fn quote_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20
                || (0x7f..=0x9f).contains(&(ch as u32))
                || matches!(ch as u32, 0x2028 | 0x2029 | 0xfffe | 0xffff) =>
            {
                out.push_str(&format!("\\u{:04x}", ch as u32));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn is_plain_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_' || first == '$') {
        return false;
    }
    if !chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.')) {
        return false;
    }
    !matches!(
        key.to_ascii_lowercase().as_str(),
        "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "y" | "n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::collections::BTreeMap;

    fn citation(file: &str, start_line: u32, end_line: u32, snippet: &str) -> Citation {
        Citation {
            file: file.to_owned(),
            start_line,
            end_line,
            snippet: snippet.to_owned(),
        }
    }

    fn schema_fragment() -> SchemaFragment {
        let mut properties = BTreeMap::new();
        properties.insert(
            "id".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: true,
                citation: citation("sim/src/domain.rs", 121, 121, "    pub id: String,"),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
        properties.insert(
            "seed".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::Integer,
                format: None,
                schema_ref: None,
                required: true,
                citation: citation("sim/src/domain.rs", 122, 122, "    pub seed: u64,"),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
        properties.insert(
            "tags".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::Array,
                format: None,
                schema_ref: None,
                required: false,
                citation: citation("sim/src/domain.rs", 123, 123, "    pub tags: Vec<String>,"),
                description: None,
                properties: BTreeMap::new(),
                items: Some(Box::new(PropertyDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    pattern: None,
                    nullable: false,
                    schema_type: SchemaType::String,
                    format: None,
                    schema_ref: None,
                    required: false,
                    citation: citation("sim/src/domain.rs", 123, 123, "    pub tags: Vec<String>,"),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                })),
            },
        );
        SchemaFragment {
            constraints: crate::core::fragment::Constraints::default(),
            schema_type: crate::core::fragment::SchemaType::Object,
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: citation(
                "sim/src/domain.rs",
                120,
                123,
                "pub struct RunSummary {\n    pub id: String,\n    pub seed: u64,\n}",
            ),
            description: Some("Summary metadata for a simulation run.".to_owned()),
            properties,
        }
    }

    fn request_schema_fragment() -> SchemaFragment {
        let mut properties = BTreeMap::new();
        properties.insert(
            "seed".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::Integer,
                format: None,
                schema_ref: None,
                required: true,
                citation: citation("sim/src/protocol.rs", 12, 12, "    pub seed: u64,"),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
        SchemaFragment {
            constraints: crate::core::fragment::Constraints::default(),
            schema_type: crate::core::fragment::SchemaType::Object,
            task_id: "schema:CreateRunRequest".to_owned(),
            name: "CreateRunRequest".to_owned(),
            source_kind: SourceKind::LlmDraft,
            citation: citation("sim/src/protocol.rs", 10, 12, "struct CreateRunRequest"),
            description: None,
            properties,
        }
    }

    fn typed_route() -> RouteFragment {
        let mut responses = BTreeMap::new();
        responses.insert(
            "201".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: Some("RunSummary".to_owned()),
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: citation(
                    "sim/src/server.rs",
                    505,
                    505,
                    "Ok((StatusCode::CREATED, Json(summary)))",
                ),
                description: Some("Run created.".to_owned()),
            },
        );
        responses.insert(
            "401".to_owned(),
            ResponseDraft {
                items: None,
                content_type: None,
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: citation("sim/src/server.rs", 486, 486, "StatusCode::UNAUTHORIZED"),
                description: None,
            },
        );
        RouteFragment {
            task_id: "route:POST /api/runs".to_owned(),
            method: Method::Post,
            operation_id: None,
            path: "/api/runs".to_owned(),
            transport: Transport::Http,
            operation_citation: citation(
                "sim/src/server.rs",
                334,
                334,
                ".route(\"/api/runs\", get(get_runs).post(post_run))",
            ),
            handler_citation: citation("sim/src/server.rs", 480, 484, "async fn post_run(...)"),
            summary: Some("Create a new simulation run.".to_owned()),
            description: Some("Starts a simulation run and returns its summary.".to_owned()),
            security: Some(SecurityDraft {
                scheme: "bearer".to_owned(),
                name: "operatorPasscode".to_owned(),
                header_name: None,
                citation: citation(
                    "sim/src/server.rs",
                    485,
                    487,
                    "if let Err(resp) = require_write_gate(&state, &headers, addr) {",
                ),
            }),
            parameters: Vec::new(),
            request_body: Some(RequestBodyDraft {
                content_type: "application/json".to_owned(),
                required: false,
                schema_ref: Some("CreateRunRequest".to_owned()),
                properties: BTreeMap::new(),
                citation: citation(
                    "sim/src/server.rs",
                    482,
                    482,
                    "    Json(req): Json<CreateRunRequest>,",
                ),
                description: None,
            }),
            responses,
        }
    }

    fn inline_route() -> RouteFragment {
        let mut properties = BTreeMap::new();
        properties.insert(
            "ok".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::Boolean,
                format: None,
                schema_ref: None,
                required: true,
                citation: citation("sim/src/server.rs", 482, 482, "json!({ \"ok\": true })"),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
        let mut headers = BTreeMap::new();
        headers.insert(
            "X-Request-Id".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: false,
                citation: citation("sim/src/server.rs", 483, 483, "X-Request-Id"),
                description: Some("Correlation id.".to_owned()),
                properties: BTreeMap::new(),
                items: None,
            },
        );
        let mut responses = BTreeMap::new();
        responses.insert(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties,
                headers,
                citation: citation("sim/src/server.rs", 482, 482, "json!({ \"ok\": true })"),
                description: None,
            },
        );
        RouteFragment {
            task_id: "route:GET /api/runs/{id}".to_owned(),
            method: Method::Get,
            operation_id: None,
            path: "/api/runs/{id}".to_owned(),
            transport: Transport::Http,
            operation_citation: citation(
                "sim/src/server.rs",
                335,
                335,
                ".route(\"/api/runs/{id}\", get(get_run))",
            ),
            handler_citation: citation("sim/src/server.rs", 520, 520, "async fn get_run(...)"),
            summary: None,
            description: None,
            security: None,
            parameters: vec![ParameterDraft {
                constraints: crate::core::fragment::Constraints::default(),
                name: "id".to_owned(),
                location: ParameterLocation::Path,
                required: false,
                schema_type: SchemaType::String,
                format: None,
                pattern: None,
                citation: citation("sim/src/server.rs", 521, 521, "Path(id): Path<String>"),
                description: Some("Run identifier.".to_owned()),
            }],
            request_body: None,
            responses,
        }
    }

    fn sse_route() -> RouteFragment {
        let mut responses = BTreeMap::new();
        responses.insert(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("text/event-stream".to_owned()),
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: citation("sim/src/server.rs", 560, 560, "Sse::new(stream)"),
                description: Some("Event stream.".to_owned()),
            },
        );
        RouteFragment {
            task_id: "route:GET /api/runs/{id}/replay/stream".to_owned(),
            method: Method::Get,
            operation_id: None,
            path: "/api/runs/{id}/replay/stream".to_owned(),
            transport: Transport::Sse,
            operation_citation: citation(
                "sim/src/server.rs",
                336,
                336,
                ".route(\"/api/runs/{id}/replay/stream\", get(replay_stream))",
            ),
            handler_citation: citation(
                "sim/src/server.rs",
                555,
                560,
                "async fn replay_stream(...)",
            ),
            summary: None,
            description: None,
            security: None,
            parameters: vec![ParameterDraft {
                constraints: crate::core::fragment::Constraints::default(),
                name: "id".to_owned(),
                location: ParameterLocation::Path,
                required: true,
                schema_type: SchemaType::String,
                format: None,
                pattern: None,
                citation: citation("sim/src/server.rs", 556, 556, "Path(id): Path<String>"),
                description: None,
            }],
            request_body: None,
            responses,
        }
    }

    fn fixture_input<'a>(
        schemas: &'a [SchemaFragment],
        routes: &'a [RouteFragment],
        evidence: &'a [PointerEvidence],
    ) -> EmitInput<'a> {
        EmitInput::new(schemas, routes, evidence)
            .with_title("Simulation API")
            .with_version("1.2.3")
    }

    fn evidence_map(json: &str) -> serde_json::Map<String, Value> {
        let value: Value = serde_json::from_str(json).expect("valid evidence JSON");
        assert_eq!(value["openapi"], "3.1.0");
        value["elements"]
            .as_object()
            .expect("elements object")
            .clone()
    }

    #[test]
    fn golden_full_spec_with_typed_and_inline_routes() {
        let schemas = vec![schema_fragment(), request_schema_fragment()];
        let routes = vec![typed_route(), inline_route(), sse_route()];
        let evidence = vec![
            PointerEvidence::new("/paths/POST ~1api~1runs", Evidence::Observed(3)),
            PointerEvidence::new("/components/schemas/RunSummary", Evidence::Static),
        ];
        let input = fixture_input(&schemas, &routes, &evidence);
        let output = emit(&input).expect("emit spec");

        let expected_yaml = r##"openapi: "3.1.0"
info:
  title: "Simulation API"
  version: "1.2.3"
paths:
  "/api/runs":
    post:
      summary: "Create a new simulation run."
      description: "Starts a simulation run and returns its summary."
      requestBody:
        content:
          "application/json":
            schema:
              $ref: "#/components/schemas/CreateRunRequest"
      responses:
        "201":
          description: "Run created."
          content:
            "application/json":
              schema:
                $ref: "#/components/schemas/RunSummary"
        "401":
          description: "Unauthorized"
      security:
        - operatorPasscode: []
  "/api/runs/{id}":
    get:
      parameters:
        - name: "id"
          in: "path"
          required: true
          description: "Run identifier."
          schema:
            type: "string"
      responses:
        "200":
          description: "OK"
          headers:
            X-Request-Id:
              description: "Correlation id."
              required: false
              schema:
                type: "string"
          content:
            "application/json":
              schema:
                type: "object"
                required:
                  - "ok"
                properties:
                  ok:
                    type: "boolean"
  "/api/runs/{id}/replay/stream":
    get:
      parameters:
        - name: "id"
          in: "path"
          required: true
          schema:
            type: "string"
      responses:
        "200":
          description: "Event stream."
          content:
            "text/event-stream": {}
      x-transport: "sse"
components:
  schemas:
    CreateRunRequest:
      type: "object"
      required:
        - "seed"
      properties:
        seed:
          type: "integer"
    RunSummary:
      type: "object"
      description: "Summary metadata for a simulation run."
      required:
        - "id"
        - "seed"
      properties:
        id:
          type: "string"
        seed:
          type: "integer"
        tags:
          type: "array"
          items:
            type: "string"
  securitySchemes:
    operatorPasscode:
      type: "http"
      scheme: "bearer"
"##;
        assert_eq!(output.yaml, expected_yaml);

        let expected_json = r#"{
  "openapi": "3.1.0",
  "format_version": "1.2",
  "$schema": "https://vimanam.dev/nasca/schemas/evidence-v1.schema.json",
  "elements": {
    "/components/schemas/CreateRunRequest": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/protocol.rs",
        "start_line": 10,
        "end_line": 12
      }
    },
    "/components/schemas/CreateRunRequest/properties/seed": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/protocol.rs",
        "start_line": 12,
        "end_line": 12
      }
    },
    "/components/schemas/RunSummary": {
      "evidence": "static",
      "citation": {
        "file": "sim/src/domain.rs",
        "start_line": 120,
        "end_line": 123
      }
    },
    "/components/schemas/RunSummary/description": {
      "evidence": "inferred"
    },
    "/components/schemas/RunSummary/properties/id": {
      "evidence": "static",
      "citation": {
        "file": "sim/src/domain.rs",
        "start_line": 121,
        "end_line": 121
      }
    },
    "/components/schemas/RunSummary/properties/seed": {
      "evidence": "static",
      "citation": {
        "file": "sim/src/domain.rs",
        "start_line": 122,
        "end_line": 122
      }
    },
    "/components/schemas/RunSummary/properties/tags": {
      "evidence": "static",
      "citation": {
        "file": "sim/src/domain.rs",
        "start_line": 123,
        "end_line": 123
      }
    },
    "/components/schemas/RunSummary/properties/tags/items": {
      "evidence": "static",
      "citation": {
        "file": "sim/src/domain.rs",
        "start_line": 123,
        "end_line": 123
      }
    },
    "/components/securitySchemes/operatorPasscode": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 485,
        "end_line": 487
      }
    },
    "/paths/GET ~1api~1runs~1{id}": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 335,
        "end_line": 335
      }
    },
    "/paths/GET ~1api~1runs~1{id}/parameters/0": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 521,
        "end_line": 521
      }
    },
    "/paths/GET ~1api~1runs~1{id}/parameters/0/description": {
      "evidence": "inferred"
    },
    "/paths/GET ~1api~1runs~1{id}/responses/200": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 482,
        "end_line": 482
      }
    },
    "/paths/GET ~1api~1runs~1{id}/responses/200/headers/X-Request-Id": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 483,
        "end_line": 483
      }
    },
    "/paths/GET ~1api~1runs~1{id}/responses/200/headers/X-Request-Id/description": {
      "evidence": "inferred"
    },
    "/paths/GET ~1api~1runs~1{id}/responses/200/properties/ok": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 482,
        "end_line": 482
      }
    },
    "/paths/GET ~1api~1runs~1{id}~1replay~1stream": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 336,
        "end_line": 336
      }
    },
    "/paths/GET ~1api~1runs~1{id}~1replay~1stream/parameters/0": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 556,
        "end_line": 556
      }
    },
    "/paths/GET ~1api~1runs~1{id}~1replay~1stream/responses/200": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 560,
        "end_line": 560
      }
    },
    "/paths/GET ~1api~1runs~1{id}~1replay~1stream/responses/200/description": {
      "evidence": "inferred"
    },
    "/paths/POST ~1api~1runs": {
      "evidence": "observed:3",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 334,
        "end_line": 334
      }
    },
    "/paths/POST ~1api~1runs/description": {
      "evidence": "inferred"
    },
    "/paths/POST ~1api~1runs/requestBody": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 482,
        "end_line": 482
      }
    },
    "/paths/POST ~1api~1runs/responses/201": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 505,
        "end_line": 505
      }
    },
    "/paths/POST ~1api~1runs/responses/201/description": {
      "evidence": "inferred"
    },
    "/paths/POST ~1api~1runs/responses/401": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 486,
        "end_line": 486
      }
    },
    "/paths/POST ~1api~1runs/security": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 485,
        "end_line": 487
      }
    },
    "/paths/POST ~1api~1runs/summary": {
      "evidence": "inferred"
    }
  }
}
"#;
        assert_eq!(output.evidence_json, expected_json);

        // The golden sidecar is also the schema's own regression fixture:
        // a shape change here must be reflected in evidence-v1.schema.json.
        let expected_value: Value = serde_json::from_str(expected_json).expect("golden sidecar");
        let schema: Value =
            serde_json::from_str(include_str!("../../schemas/evidence-v1.schema.json"))
                .expect("evidence schema parses");
        let validator = jsonschema::validator_for(&schema).expect("compile evidence schema");
        let schema_errors: Vec<String> = validator
            .iter_errors(&expected_value)
            .map(|error| error.to_string())
            .collect();
        assert!(
            schema_errors.is_empty(),
            "golden evidence.json violates evidence-v1.schema.json: {schema_errors:#?}"
        );
    }

    #[test]
    fn sidecar_provenance_is_optional_and_preserves_default_shape() {
        let schemas = vec![schema_fragment()];
        let without = emit(&EmitInput::new(&schemas, &[], &[])).expect("emit without provenance");
        let without_json: Value =
            serde_json::from_str(&without.evidence_json).expect("parse sidecar");
        assert_eq!(without_json["openapi"], "3.1.0");
        assert!(
            without_json.get("provenance").is_none(),
            "provenance must be omitted when not supplied: {without_json}"
        );
        assert!(without_json["elements"].is_object());

        let provenance = EvidenceProvenance {
            commit: "abc123".to_owned(),
            nasca_version: "0.1.0".to_owned(),
            generated_at: "2026-12-17T04:00:21Z".to_owned(),
        };
        let with = emit(&EmitInput::new(&schemas, &[], &[]).with_provenance(provenance.clone()))
            .expect("emit with provenance");
        let with_json: Value = serde_json::from_str(&with.evidence_json).expect("parse sidecar");
        assert_eq!(with_json["openapi"], "3.1.0");
        assert_eq!(with_json["provenance"]["commit"], "abc123");
        assert_eq!(with_json["provenance"]["nasca_version"], "0.1.0");
        assert_eq!(
            with_json["provenance"]["generated_at"],
            "2026-12-17T04:00:21Z"
        );
        assert_eq!(with_json["elements"], without_json["elements"]);
        assert_eq!(with.yaml, without.yaml);

        // Empty workspace sidecar keeps provenance and an empty elements map.
        let empty = emit(&EmitInput::new(&[], &[], &[]).with_provenance(provenance))
            .expect("emit empty with provenance");
        let empty_json: Value = serde_json::from_str(&empty.evidence_json).expect("parse sidecar");
        assert_eq!(empty_json["provenance"]["commit"], "abc123");
        assert!(
            empty_json["elements"]
                .as_object()
                .expect("elements object")
                .is_empty()
        );
    }

    #[test]
    fn sidecar_carries_format_version_and_schema_url() {
        let schemas = vec![schema_fragment()];
        let output = emit(&EmitInput::new(&schemas, &[], &[])).expect("emit sidecar");
        let json: Value = serde_json::from_str(&output.evidence_json).expect("parse sidecar");
        assert_eq!(json["format_version"], EVIDENCE_FORMAT_VERSION);
        assert_eq!(json["format_version"], "1.2");
        assert_eq!(json["$schema"], EVIDENCE_SCHEMA_URL);
        assert_eq!(json["openapi"], "3.1.0");
    }

    #[test]
    fn runtime_sanity_rejects_invalid_sidecar_entries() {
        let entry = |evidence: Evidence, citation: Option<Citation>| RecordedEntry {
            evidence,
            citation,
            depends_on: Vec::new(),
        };
        let render = |pointer: &str, entry: RecordedEntry| {
            render_evidence_json(&BTreeMap::from([(pointer.to_owned(), entry)]), &[], None)
        };

        // A well-formed entry renders.
        assert!(
            render(
                "/components/schemas/Run",
                entry(
                    Evidence::Observed(2),
                    Some(citation("src/server.rs", 5, 6, "pub struct Run {"))
                )
            )
            .is_ok()
        );

        let bad_pointer = render("components/schemas/Run", entry(Evidence::Cited, None))
            .expect_err("pointer without a leading slash is rejected");
        assert!(matches!(
            bad_pointer,
            EmitError::InvalidSidecarEntry { ref pointer, .. } if pointer == "components/schemas/Run"
        ));

        assert!(matches!(
            render("/paths/GET ~1x", entry(Evidence::Observed(0), None)),
            Err(EmitError::InvalidSidecarEntry { .. })
        ));
        assert!(matches!(
            render(
                "/paths/GET ~1x",
                entry(Evidence::Cited, Some(citation("", 1, 1, "line")))
            ),
            Err(EmitError::InvalidSidecarEntry { .. })
        ));
        assert!(matches!(
            render(
                "/paths/GET ~1x",
                entry(
                    Evidence::Cited,
                    Some(citation("src/server.rs", 0, 1, "line"))
                )
            ),
            Err(EmitError::InvalidSidecarEntry { .. })
        ));
        assert!(matches!(
            render(
                "/paths/GET ~1x",
                entry(
                    Evidence::Cited,
                    Some(citation("src/server.rs", 9, 4, "line"))
                )
            ),
            Err(EmitError::InvalidSidecarEntry { .. })
        ));

        // Dependency entries are sanity-checked too.
        let with_dependency = |dependency: Dependency| RecordedEntry {
            evidence: Evidence::Cited,
            citation: None,
            depends_on: vec![dependency],
        };
        let valid_dependency = Dependency {
            file: "src/ids.rs".to_owned(),
            start_line: Some(1),
            end_line: Some(3),
            kind: crate::core::dependency::DependencyKind::TypeDefinition,
            name: Some("RunId".to_owned()),
            snippet: None,
        };
        assert!(render("/paths/GET ~1x", with_dependency(valid_dependency.clone())).is_ok());
        let mut empty_file = valid_dependency.clone();
        empty_file.file = String::new();
        assert!(matches!(
            render("/paths/GET ~1x", with_dependency(empty_file)),
            Err(EmitError::InvalidSidecarEntry { .. })
        ));
        let mut inverted = valid_dependency;
        inverted.end_line = Some(0);
        assert!(matches!(
            render("/paths/GET ~1x", with_dependency(inverted)),
            Err(EmitError::InvalidSidecarEntry { .. })
        ));
    }

    #[test]
    fn nullable_types_use_2020_12_type_arrays_not_nullable_keyword() {
        let schemas = vec![schema_fragment()];
        let input = EmitInput::new(&schemas, &[], &[])
            .with_nullable_pointers(["/components/schemas/RunSummary/properties/id"]);
        let output = emit(&input).expect("emit nullable spec");
        assert!(
            output
                .yaml
                .contains("        id:\n          type: [\"string\", \"null\"]\n"),
            "{}",
            output.yaml
        );
        assert!(!output.yaml.contains("nullable"));
        assert_eq!(
            json_schema_type_array(SchemaType::String, true),
            vec!["string", "null"]
        );
        assert_eq!(json_schema_type_array(SchemaType::Null, true), vec!["null"]);
        assert_eq!(
            json_schema_type_array(SchemaType::Integer, false),
            vec!["integer"]
        );
    }

    #[test]
    fn security_schemes_are_lifted_and_referenced() {
        let mut properties = BTreeMap::new();
        properties.insert(
            "id".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: true,
                citation: citation("sim/src/domain.rs", 1, 1, "pub id: String,"),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
        let mut responses = BTreeMap::new();
        responses.insert(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: None,
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: citation("sim/src/server.rs", 10, 10, "StatusCode::OK"),
                description: None,
            },
        );
        let route = RouteFragment {
            task_id: "route:GET /secure".to_owned(),
            method: Method::Get,
            operation_id: None,
            path: "/secure".to_owned(),
            transport: Transport::Http,
            operation_citation: citation("sim/src/server.rs", 1, 1, ".route(\"/secure\", get(h))"),
            handler_citation: citation("sim/src/server.rs", 2, 2, "async fn h()"),
            summary: None,
            description: None,
            security: Some(SecurityDraft {
                scheme: "api_key".to_owned(),
                name: "X-API-Key".to_owned(),
                header_name: None,
                citation: citation("sim/src/server.rs", 3, 3, "require_api_key"),
            }),
            parameters: Vec::new(),
            request_body: None,
            responses,
        };
        let extra = vec![
            SecurityScheme::new(
                "basicAuth",
                "basic",
                citation("sim/src/server.rs", 4, 4, "middleware"),
            ),
            SecurityScheme::new(
                "oauth",
                "oauth2",
                citation("sim/src/server.rs", 5, 5, "middleware"),
            ),
            SecurityScheme::new(
                "oidc",
                "openIdConnect",
                citation("sim/src/server.rs", 6, 6, "middleware"),
            ),
        ];
        let routes = [route];
        let input = EmitInput::new(&[], &routes, &[]).with_security_schemes(&extra);
        let output = emit(&input).expect("emit security spec");
        assert!(
            output
                .yaml
                .contains("      security:\n        - X-API-Key: []\n")
        );
        assert!(output.yaml.contains(
            "  securitySchemes:\n    X-API-Key:\n      type: \"apiKey\"\n      in: \"header\"\n      name: \"X-API-Key\"\n"
        ));
        assert!(
            output
                .yaml
                .contains("    basicAuth:\n      type: \"http\"\n      scheme: \"basic\"\n")
        );
        assert!(
            output
                .yaml
                .contains("    oauth:\n      type: \"oauth2\"\n      flows: {}\n")
        );
        assert!(
            output.yaml.contains(
                "    oidc:\n      type: \"openIdConnect\"\n      openIdConnectUrl: \"\"\n"
            )
        );
        let elements = evidence_map(&output.evidence_json);
        assert!(elements.contains_key("/components/securitySchemes/X-API-Key"));
        assert!(elements.contains_key("/paths/GET ~1secure/security"));
    }

    #[test]
    fn conflicting_security_schemes_are_rejected() {
        let mut responses = BTreeMap::new();
        responses.insert(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: None,
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: citation("sim/src/server.rs", 10, 10, "StatusCode::OK"),
                description: None,
            },
        );
        let mut route = typed_route();
        route.security = Some(SecurityDraft {
            scheme: "bearer".to_owned(),
            name: "shared".to_owned(),
            header_name: None,
            citation: citation("sim/src/server.rs", 3, 3, "require_auth"),
        });
        route.responses = responses;
        route.path = "/conflict".to_owned();
        route.task_id = "route:POST /conflict".to_owned();
        route.request_body = None;
        let extra = vec![SecurityScheme::new(
            "shared",
            "api_key",
            citation("sim/src/server.rs", 4, 4, "require_auth"),
        )];
        let routes = [route];
        let input = EmitInput::new(&[], &routes, &[]).with_security_schemes(&extra);
        assert_eq!(
            emit(&input),
            Err(EmitError::ConflictingSecurityScheme {
                name: "shared".to_owned()
            })
        );
    }

    #[test]
    fn dangling_refs_are_rejected() {
        let mut route = typed_route();
        let request_body = route.request_body.as_mut().expect("request body");
        request_body.schema_ref = Some("MissingSchema".to_owned());
        let routes = [route];
        let input = EmitInput::new(&[], &routes, &[]);
        assert_eq!(
            emit(&input),
            Err(EmitError::DanglingRef {
                pointer: "/paths/POST ~1api~1runs/requestBody".to_owned(),
                target: "MissingSchema".to_owned(),
            })
        );

        let mut route = inline_route();
        let response = route.responses.get_mut("200").expect("200 response");
        // A body is either a `$ref` or inline properties, never both (L2);
        // clear the inline fields so this exercises the dangling `$ref` check.
        response.properties.clear();
        response.schema_ref = Some("Gone".to_owned());
        let routes = [route];
        let input = EmitInput::new(&[], &routes, &[]);
        assert_eq!(
            emit(&input),
            Err(EmitError::DanglingRef {
                pointer: "/paths/GET ~1api~1runs~1{id}/responses/200".to_owned(),
                target: "Gone".to_owned(),
            })
        );
    }

    #[test]
    fn inline_evidence_matches_sidecar_and_clean_mode_has_no_extensions() {
        let schemas = vec![schema_fragment(), request_schema_fragment()];
        let routes = vec![typed_route(), inline_route()];
        let evidence = vec![PointerEvidence::new(
            "/paths/POST ~1api~1runs",
            Evidence::Observed(2),
        )];
        let clean = emit(&fixture_input(&schemas, &routes, &evidence)).expect("clean emit");
        let inline = emit(&fixture_input(&schemas, &routes, &evidence).with_inline_evidence(true))
            .expect("inline emit");

        assert!(!clean.yaml.contains("x-evidence"));
        assert_eq!(clean.evidence_json, inline.evidence_json);

        // Every emitted element object carries x-evidence; scalar children are
        // folded into the parent's x-evidence.children map.
        assert!(inline.yaml.contains(
            "    RunSummary:\n      type: \"object\"\n      description: \"Summary metadata for a simulation run.\"\n      required:\n        - \"id\"\n        - \"seed\"\n      properties:\n        id:\n          type: \"string\"\n          x-evidence:\n            evidence: \"static\"\n            citation:\n              file: \"sim/src/domain.rs\"\n              start_line: 121\n              end_line: 121\n        seed:\n          type: \"integer\"\n          x-evidence:\n            evidence: \"static\"\n            citation:\n              file: \"sim/src/domain.rs\"\n              start_line: 122\n              end_line: 122\n        tags:\n          type: \"array\"\n          items:\n            type: \"string\"\n            x-evidence:\n              evidence: \"static\"\n              citation:\n                file: \"sim/src/domain.rs\"\n                start_line: 123\n                end_line: 123\n          x-evidence:\n            evidence: \"static\"\n            citation:\n              file: \"sim/src/domain.rs\"\n              start_line: 123\n              end_line: 123\n      x-evidence:\n        evidence: \"static\"\n        citation:\n          file: \"sim/src/domain.rs\"\n          start_line: 120\n          end_line: 123\n        children:\n          description:\n            evidence: \"inferred\"\n"
        ));
        assert!(inline.yaml.contains(
            "      x-evidence:\n        evidence: \"observed:2\"\n        citation:\n          file: \"sim/src/server.rs\"\n          start_line: 334\n          end_line: 334\n        children:\n          summary:\n            evidence: \"inferred\"\n          description:\n            evidence: \"inferred\"\n          security:\n            evidence: \"cited\"\n            citation:\n              file: \"sim/src/server.rs\"\n              start_line: 485\n              end_line: 487\n"
        ));

        // Inline x-evidence records the same grades as the sidecar.
        let elements = evidence_map(&clean.evidence_json);
        for (pointer, entry) in &elements {
            let grade = entry["evidence"].as_str().expect("evidence string");
            assert!(
                inline.yaml.contains(&format!("evidence: \"{grade}\"")),
                "inline YAML missing grade for {pointer}: {grade}"
            );
        }
    }

    #[test]
    fn evidence_covers_every_emitted_element_pointer() {
        let schemas = vec![schema_fragment(), request_schema_fragment()];
        let routes = vec![typed_route(), inline_route(), sse_route()];
        let output = emit(&fixture_input(&schemas, &routes, &[])).expect("emit spec");
        let elements = evidence_map(&output.evidence_json);
        let mut pointers: Vec<&str> = elements.keys().map(String::as_str).collect();
        pointers.sort_unstable();

        let expected = [
            "/components/schemas/CreateRunRequest",
            "/components/schemas/CreateRunRequest/properties/seed",
            "/components/schemas/RunSummary",
            "/components/schemas/RunSummary/description",
            "/components/schemas/RunSummary/properties/id",
            "/components/schemas/RunSummary/properties/seed",
            "/components/schemas/RunSummary/properties/tags",
            "/components/schemas/RunSummary/properties/tags/items",
            "/components/securitySchemes/operatorPasscode",
            "/paths/GET ~1api~1runs~1{id}",
            "/paths/GET ~1api~1runs~1{id}/parameters/0",
            "/paths/GET ~1api~1runs~1{id}/parameters/0/description",
            "/paths/GET ~1api~1runs~1{id}/responses/200",
            "/paths/GET ~1api~1runs~1{id}/responses/200/headers/X-Request-Id",
            "/paths/GET ~1api~1runs~1{id}/responses/200/headers/X-Request-Id/description",
            "/paths/GET ~1api~1runs~1{id}/responses/200/properties/ok",
            "/paths/GET ~1api~1runs~1{id}~1replay~1stream",
            "/paths/GET ~1api~1runs~1{id}~1replay~1stream/parameters/0",
            "/paths/GET ~1api~1runs~1{id}~1replay~1stream/responses/200",
            "/paths/GET ~1api~1runs~1{id}~1replay~1stream/responses/200/description",
            "/paths/POST ~1api~1runs",
            "/paths/POST ~1api~1runs/description",
            "/paths/POST ~1api~1runs/requestBody",
            "/paths/POST ~1api~1runs/responses/201",
            "/paths/POST ~1api~1runs/responses/201/description",
            "/paths/POST ~1api~1runs/responses/401",
            "/paths/POST ~1api~1runs/security",
            "/paths/POST ~1api~1runs/summary",
        ];
        assert_eq!(pointers, expected);

        for entry in elements.values() {
            let grade = entry["evidence"].as_str().expect("evidence string");
            assert!(
                matches!(grade, "inferred" | "cited" | "static") || grade.starts_with("observed:"),
                "unexpected evidence spelling {grade:?}"
            );
            if let Some(citation) = entry.get("citation") {
                assert!(citation["file"].is_string());
                assert!(citation["start_line"].is_u64());
                assert!(citation["end_line"].is_u64());
                assert!(citation.get("snippet").is_none());
            }
        }
    }

    #[test]
    fn output_is_deterministic_and_input_order_independent() {
        let schemas = vec![schema_fragment(), request_schema_fragment()];
        let routes = vec![typed_route(), inline_route(), sse_route()];
        let evidence = vec![
            PointerEvidence::new("/components/schemas/RunSummary", Evidence::Static),
            PointerEvidence::new("/paths/POST ~1api~1runs", Evidence::Observed(3)),
        ];
        let baseline = emit(&fixture_input(&schemas, &routes, &evidence)).expect("emit");
        let repeated = emit(&fixture_input(&schemas, &routes, &evidence)).expect("emit again");
        assert_eq!(baseline, repeated);

        let mut schemas_rev = schemas.clone();
        schemas_rev.reverse();
        let mut routes_rev = routes.clone();
        routes_rev.reverse();
        let mut evidence_rev = evidence.clone();
        evidence_rev.reverse();
        let shuffled =
            emit(&fixture_input(&schemas_rev, &routes_rev, &evidence_rev)).expect("emit shuffled");
        assert_eq!(baseline, shuffled);

        assert!(baseline.yaml.ends_with('\n'));
        assert!(baseline.evidence_json.ends_with('\n'));
        assert!(!baseline.yaml.contains('\t'));
    }

    #[test]
    fn duplicate_evidence_entries_merge_deterministically() {
        let schemas = vec![schema_fragment()];
        let evidence = vec![
            PointerEvidence::new("/components/schemas/RunSummary", Evidence::Observed(2)),
            PointerEvidence::new("/components/schemas/RunSummary", Evidence::Observed(5)),
            PointerEvidence::new("/components/schemas/RunSummary", Evidence::Cited)
                .with_citation(citation("a.rs", 1, 1, "snippet")),
        ];
        let output = emit(&EmitInput::new(&schemas, &[], &evidence)).expect("emit");
        let elements = evidence_map(&output.evidence_json);
        let entry = &elements["/components/schemas/RunSummary"];
        assert_eq!(entry["evidence"], "observed:5");
        assert_eq!(entry["citation"]["file"], "a.rs");
    }

    #[test]
    fn inadmissible_evidence_is_rejected() {
        let schemas = vec![schema_fragment()];
        let evidence = vec![PointerEvidence::new(
            "/components/schemas/RunSummary",
            Evidence::Observed(0),
        )];
        assert_eq!(
            emit(&EmitInput::new(&schemas, &[], &evidence)),
            Err(EmitError::InadmissibleEvidence {
                pointer: "/components/schemas/RunSummary".to_owned(),
                evidence: Evidence::Observed(0),
            })
        );

        let evidence = vec![PointerEvidence::new(
            "/components/schemas/RunSummary/properties/id",
            Evidence::Inferred,
        )];
        assert_eq!(
            emit(&EmitInput::new(&schemas, &[], &evidence)),
            Err(EmitError::InadmissibleEvidence {
                pointer: "/components/schemas/RunSummary/properties/id".to_owned(),
                evidence: Evidence::Inferred,
            })
        );
    }

    #[test]
    fn captured_values_are_read_back_as_they_were() {
        let mut texts: Vec<String> = [
            "", "~", "null", "yes", "1e3", "- a", "a: b # c", "{", "&a", "*a", "<<",
        ]
        .map(str::to_owned)
        .to_vec();
        texts.extend(
            (0..=0x2_ffff)
                .filter_map(char::from_u32)
                .collect::<Vec<_>>()
                .chunks(97)
                .map(|chars| chars.iter().collect::<String>()),
        );
        let mut fields: serde_json::Map<String, serde_json::Value> = texts
            .iter()
            .map(|text| (text.clone(), serde_json::json!([text, {}, [], [[text]]])))
            .collect();
        fields.insert(
            "numbers".to_owned(),
            serde_json::json!([0, -1, 1.5, 1e300, 1e-9, i64::MIN, u64::MAX, true, null]),
        );
        let value = serde_json::Value::Object(fields);
        let yaml = render_yaml(&Yaml::Map(vec![("value".to_owned(), json_yaml(&value))]));
        let read: serde_json::Value = serde_yaml_ng::from_str(&yaml).expect("yaml");
        assert_eq!(read["value"], value);
    }

    #[test]
    fn special_characters_are_quoted_and_pointers_escaped() {
        let mut properties = BTreeMap::new();
        properties.insert(
            "weird/name~x".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: true,
                citation: citation("weird file.rs", 1, 1, "field"),
                description: Some("line1\nline2: \"quoted\" \\ backslash".to_owned()),
                properties: BTreeMap::new(),
                items: None,
            },
        );
        let schema = SchemaFragment {
            constraints: crate::core::fragment::Constraints::default(),
            schema_type: crate::core::fragment::SchemaType::Object,
            task_id: "schema:Weird/Name".to_owned(),
            name: "Weird/Name".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: citation("weird file.rs", 1, 2, "struct Weird"),
            description: Some("Multi\nline: \"quoted\"".to_owned()),
            properties,
        };
        let mut headers = BTreeMap::new();
        headers.insert(
            "X-Weird: #1".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: true,
                citation: citation("weird file.rs", 3, 3, "header"),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
        let mut responses = BTreeMap::new();
        responses.insert(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/vnd.test+json".to_owned()),
                schema_ref: Some("Weird/Name".to_owned()),
                properties: BTreeMap::new(),
                headers,
                citation: citation("weird file.rs", 4, 4, "200"),
                description: None,
            },
        );
        let route = RouteFragment {
            task_id: "route:GET /api/weird/{a}:{b}".to_owned(),
            method: Method::Get,
            operation_id: None,
            path: "/api/weird/{a}:{b}".to_owned(),
            transport: Transport::Http,
            operation_citation: citation("weird file.rs", 5, 5, "route"),
            handler_citation: citation("weird file.rs", 6, 6, "handler"),
            summary: Some("Summary: with \"quotes\"".to_owned()),
            description: Some("Line one\nLine two".to_owned()),
            security: None,
            parameters: vec![
                ParameterDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    name: "a".to_owned(),
                    location: ParameterLocation::Path,
                    required: true,
                    schema_type: SchemaType::String,
                    format: None,
                    pattern: None,
                    citation: citation("weird file.rs", 7, 7, "Path(a)"),
                    description: None,
                },
                ParameterDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    name: "b".to_owned(),
                    location: ParameterLocation::Path,
                    required: true,
                    schema_type: SchemaType::String,
                    format: None,
                    pattern: None,
                    citation: citation("weird file.rs", 8, 8, "Path(b)"),
                    description: None,
                },
            ],
            request_body: None,
            responses,
        };

        let output = emit(&EmitInput::new(&[schema], &[route], &[])).expect("emit weird spec");
        // Schema/property keys with special characters are quoted and escaped.
        assert!(output.yaml.contains("    \"Weird/Name\":\n"));
        assert!(output.yaml.contains("        \"weird/name~x\":\n"));
        // $ref escapes the JSON Pointer token.
        assert!(
            output
                .yaml
                .contains("$ref: \"#/components/schemas/Weird~1Name\"\n")
        );
        // Path keys with braces/colons are quoted; YAML special characters in
        // descriptions are escaped.
        assert!(output.yaml.contains("  \"/api/weird/{a}:{b}\":\n"));
        assert!(
            output
                .yaml
                .contains("      summary: \"Summary: with \\\"quotes\\\"\"\n")
        );
        assert!(
            output
                .yaml
                .contains("      description: \"Line one\\nLine two\"\n")
        );
        assert!(
            output
                .yaml
                .contains("      description: \"Multi\\nline: \\\"quoted\\\"\"\n")
        );
        assert!(
            output.yaml.contains(
                "          description: \"line1\\nline2: \\\"quoted\\\" \\\\ backslash\"\n"
            )
        );
        assert!(output.yaml.contains("            \"X-Weird: #1\":\n"));
        assert!(
            output
                .yaml
                .contains("            \"application/vnd.test+json\":\n")
        );
        // Evidence pointers use canonical RFC 6901 escaping.
        let elements = evidence_map(&output.evidence_json);
        assert!(elements.contains_key("/components/schemas/Weird~1Name"));
        assert!(elements.contains_key("/components/schemas/Weird~1Name/properties/weird~1name~0x"));
        assert!(elements.contains_key("/paths/GET ~1api~1weird~1{a}:{b}"));
        assert!(
            elements
                .contains_key("/paths/GET ~1api~1weird~1{a}:{b}/responses/200/headers/X-Weird: #1")
        );
    }

    #[test]
    fn unused_schemas_and_empty_paths_are_emitted() {
        let schemas = vec![schema_fragment()];
        let output = emit(&EmitInput::new(&schemas, &[], &[])).expect("emit schemas only");
        assert!(output.yaml.contains("paths: {}\n"));
        assert!(output.yaml.contains("components:\n  schemas:\n"));
        assert!(!output.yaml.contains("securitySchemes"));
        assert!(output.yaml.contains("    RunSummary:\n"));

        let empty = emit(&EmitInput::default()).expect("emit empty spec");
        assert_eq!(
            empty.yaml,
            "openapi: \"3.1.0\"\ninfo:\n  title: \"Nasca API\"\n  version: \"0.1.0\"\npaths: {}\n"
        );
        let elements = evidence_map(&empty.evidence_json);
        assert!(elements.is_empty());
    }

    #[test]
    fn methods_are_emitted_in_contract_order() {
        let mut responses = BTreeMap::new();
        responses.insert(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: None,
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: citation("sim/src/server.rs", 10, 10, "StatusCode::OK"),
                description: None,
            },
        );
        let methods = [
            Method::Options,
            Method::Delete,
            Method::Post,
            Method::Get,
            Method::Head,
            Method::Patch,
            Method::Put,
        ];
        let routes: Vec<RouteFragment> = methods
            .into_iter()
            .map(|method| RouteFragment {
                task_id: format!("route:{} /items", method.as_str()),
                method,
                operation_id: None,
                path: "/items".to_owned(),
                transport: Transport::Http,
                operation_citation: citation("sim/src/server.rs", 1, 1, "route"),
                handler_citation: citation("sim/src/server.rs", 2, 2, "handler"),
                summary: None,
                description: None,
                security: None,
                parameters: Vec::new(),
                request_body: None,
                responses: responses.clone(),
            })
            .collect();
        let output = emit(&EmitInput::new(&[], &routes, &[])).expect("emit methods");
        let positions: Vec<usize> = [
            "    get:\n",
            "    post:\n",
            "    put:\n",
            "    patch:\n",
            "    delete:\n",
            "    head:\n",
            "    options:\n",
        ]
        .iter()
        .map(|needle| output.yaml.find(needle).expect("method present"))
        .collect();
        let mut sorted = positions.clone();
        sorted.sort_unstable();
        assert_eq!(positions, sorted);
    }

    #[test]
    fn inadmissible_evidence_entries_are_rejected_before_merging() {
        let schemas = vec![schema_fragment()];
        let pointer = "/components/schemas/RunSummary/properties/id";

        // An inadmissible `Inferred` for a structural pointer is rejected even
        // when an admissible `Cited` duplicate for the same pointer exists
        // (filter-first, mirroring `core::merge::assemble_spec`).
        for entries in [
            vec![
                PointerEvidence::new(pointer, Evidence::Cited).with_citation(citation(
                    "sim/src/domain.rs",
                    121,
                    121,
                    "pub id: String,",
                )),
                PointerEvidence::new(pointer, Evidence::Inferred),
            ],
            vec![
                PointerEvidence::new(pointer, Evidence::Inferred),
                PointerEvidence::new(pointer, Evidence::Cited).with_citation(citation(
                    "sim/src/domain.rs",
                    121,
                    121,
                    "pub id: String,",
                )),
            ],
        ] {
            assert_eq!(
                emit(&EmitInput::new(&schemas, &[], &entries)),
                Err(EmitError::InadmissibleEvidence {
                    pointer: pointer.to_owned(),
                    evidence: Evidence::Inferred,
                })
            );
        }

        // `Observed(0)` is rejected individually rather than being absorbed by
        // (or poisoning) a valid `Cited` duplicate for the same pointer.
        for entries in [
            vec![
                PointerEvidence::new(pointer, Evidence::Observed(0)),
                PointerEvidence::new(pointer, Evidence::Cited).with_citation(citation(
                    "sim/src/domain.rs",
                    121,
                    121,
                    "pub id: String,",
                )),
            ],
            vec![
                PointerEvidence::new(pointer, Evidence::Cited).with_citation(citation(
                    "sim/src/domain.rs",
                    121,
                    121,
                    "pub id: String,",
                )),
                PointerEvidence::new(pointer, Evidence::Observed(0)),
            ],
        ] {
            assert_eq!(
                emit(&EmitInput::new(&schemas, &[], &entries)),
                Err(EmitError::InadmissibleEvidence {
                    pointer: pointer.to_owned(),
                    evidence: Evidence::Observed(0),
                })
            );
        }

        // Admissible duplicates still merge as before.
        let entries = [
            PointerEvidence::new(pointer, Evidence::Cited).with_citation(citation(
                "sim/src/domain.rs",
                121,
                121,
                "pub id: String,",
            )),
            PointerEvidence::new(pointer, Evidence::Observed(2)),
        ];
        let output = emit(&EmitInput::new(&schemas, &[], &entries)).expect("emit");
        let elements = evidence_map(&output.evidence_json);
        assert_eq!(elements[pointer]["evidence"], "observed:2");
    }

    #[test]
    fn quote_string_escapes_yaml_forbidden_control_characters() {
        // Ordinary strings stay byte-identical to JSON escaping.
        for plain in [
            "",
            "plain",
            "line1\nline2",
            "tab\there",
            "quote\"slash\\",
            "café ☃",
        ] {
            assert_eq!(
                quote_string(plain),
                serde_json::to_string(plain).expect("json escaping")
            );
        }
        // C0 controls (other than the short escapes) are \u00XX.
        assert_eq!(quote_string("\u{0}\u{1f}"), "\"\\u0000\\u001f\"");
        // DEL and C1 controls are YAML-forbidden raw; escape them too.
        assert_eq!(quote_string("del\u{7f}"), "\"del\\u007f\"");
        assert_eq!(
            quote_string("\u{80}\u{81}\u{85}\u{9f}"),
            "\"\\u0080\\u0081\\u0085\\u009f\""
        );
        // Characters above C1 stay verbatim UTF-8.
        assert_eq!(quote_string("\u{00a0}"), "\"\u{00a0}\"");
    }

    #[test]
    fn del_and_c1_control_characters_are_escaped_in_yaml_strings() {
        let mut properties = BTreeMap::new();
        properties.insert(
            "field".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: true,
                citation: citation("src/weird.rs", 1, 1, "field"),
                description: Some("prop\u{7f}\u{80}\u{9f}desc".to_owned()),
                properties: BTreeMap::new(),
                items: None,
            },
        );
        let schema = SchemaFragment {
            constraints: crate::core::fragment::Constraints::default(),
            schema_type: crate::core::fragment::SchemaType::Object,
            task_id: "schema:Weird".to_owned(),
            name: "Weird".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: citation("src/weird\u{7f}.rs", 1, 2, "struct Weird"),
            description: Some("del\u{7f}c1\u{80}\u{85}\u{9f}end".to_owned()),
            properties,
        };
        let mut headers = BTreeMap::new();
        headers.insert(
            "X-Ctl\u{7f}\u{80}\u{9f}".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: false,
                citation: citation("src/weird.rs", 3, 3, "header"),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
        let mut responses = BTreeMap::new();
        responses.insert(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: None,
                schema_ref: None,
                properties: BTreeMap::new(),
                headers,
                citation: citation("src/weird.rs", 4, 4, "200"),
                description: None,
            },
        );
        let route = RouteFragment {
            task_id: "route:GET /ctl".to_owned(),
            method: Method::Get,
            operation_id: None,
            path: "/ctl".to_owned(),
            transport: Transport::Http,
            operation_citation: citation("src/weird.rs", 5, 5, "route"),
            handler_citation: citation("src/weird.rs", 6, 6, "handler"),
            summary: Some("sum\u{7f}\u{80}\u{9f}mary".to_owned()),
            description: None,
            security: None,
            parameters: Vec::new(),
            request_body: None,
            responses,
        };
        // Inline evidence also renders the citation `file` name in YAML.
        let output = emit(&EmitInput::new(&[schema], &[route], &[]).with_inline_evidence(true))
            .expect("emit control-character spec");

        // No raw DEL/C1 byte survives anywhere in the YAML; each is escaped.
        assert!(
            !output
                .yaml
                .bytes()
                .any(|byte| byte == 0x7f || (0x80..=0x9f).contains(&byte)),
            "raw control byte in YAML:\n{}",
            output.yaml
        );
        assert!(
            output
                .yaml
                .contains(r#"description: "del\u007fc1\u0080\u0085\u009fend""#)
        );
        assert!(
            output
                .yaml
                .contains(r#"description: "prop\u007f\u0080\u009fdesc""#)
        );
        assert!(
            output
                .yaml
                .contains(r#"summary: "sum\u007f\u0080\u009fmary""#)
        );
        assert!(output.yaml.contains(r#""X-Ctl\u007f\u0080\u009f":"#));
        assert!(output.yaml.contains(r#"file: "src/weird\u007f.rs""#));
    }

    #[test]
    fn static_fallback_route_emits_top_level_x_static_fallback() {
        // The rust-axum adapter still reports the fallback as `GET /*` with
        // transport `static_fallback` so it can be claimed and drafted, but
        // assembly emits it as the top-level `x-static-fallback` extension
        // object, never under `paths["/*"]`. Its evidence pointer is
        // `/x-static-fallback` with operation children beneath it.
        let mut responses = BTreeMap::new();
        responses.insert(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("text/html".to_owned()),
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: citation("sim/src/server.rs", 10, 10, "StatusCode::OK"),
                description: None,
            },
        );
        let route = RouteFragment {
            task_id: "route:GET /*".to_owned(),
            method: Method::Get,
            operation_id: None,
            path: "/*".to_owned(),
            transport: Transport::StaticFallback,
            operation_citation: citation("sim/src/server.rs", 1, 1, ".fallback(static_fallback)"),
            handler_citation: citation("sim/src/server.rs", 2, 2, "async fn static_fallback()"),
            summary: None,
            description: None,
            security: None,
            parameters: Vec::new(),
            request_body: None,
            responses,
        };
        let output = emit(&EmitInput::new(&[], &[route], &[])).expect("emit fallback");
        assert!(
            !output.yaml.contains("  \"/*\":\n"),
            "fallback must not be emitted under paths: {}",
            output.yaml
        );
        assert!(output.yaml.contains("paths: {}\n"), "{}", output.yaml);
        assert!(
            output
                .yaml
                .contains("x-static-fallback:\n  method: \"GET\"\n  path: \"/*\"\n  transport: \"static_fallback\"\n"),
            "{}",
            output.yaml
        );
        assert!(
            output.yaml.contains("  responses:\n    \"200\":"),
            "{}",
            output.yaml
        );
        assert!(
            !output.yaml.contains("x-transport"),
            "fallback transport is carried by the transport field: {}",
            output.yaml
        );
        let elements = evidence_map(&output.evidence_json);
        assert!(elements.contains_key("/x-static-fallback"));
        assert!(elements.contains_key("/x-static-fallback/responses/200"));
        assert!(!elements.contains_key("/paths/GET ~1*"));
        assert_eq!(
            elements["/x-static-fallback"]["citation"]["start_line"],
            serde_json::json!(1)
        );
    }

    #[test]
    fn static_fallback_route_emits_summary_and_security_under_x_static_fallback() {
        let mut responses = BTreeMap::new();
        responses.insert(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("text/html".to_owned()),
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: citation("sim/src/server.rs", 10, 10, "StatusCode::OK"),
                description: None,
            },
        );
        let route = RouteFragment {
            task_id: "route:GET /*".to_owned(),
            method: Method::Get,
            operation_id: None,
            path: "/*".to_owned(),
            transport: Transport::StaticFallback,
            operation_citation: citation("sim/src/server.rs", 1, 1, ".fallback(static_fallback)"),
            handler_citation: citation("sim/src/server.rs", 2, 2, "async fn static_fallback()"),
            summary: Some("Static fallback page.".to_owned()),
            description: None,
            security: Some(crate::core::fragment::SecurityDraft {
                scheme: "bearer".to_owned(),
                name: "operatorPasscode".to_owned(),
                header_name: None,
                citation: citation("sim/src/server.rs", 3, 3, "require_auth"),
            }),
            parameters: Vec::new(),
            request_body: None,
            responses,
        };
        let output = emit(&EmitInput::new(&[], &[route], &[])).expect("emit fallback");
        assert!(
            output.yaml.contains("x-static-fallback:\n"),
            "{}",
            output.yaml
        );
        assert!(
            output
                .yaml
                .contains("  summary: \"Static fallback page.\"\n"),
            "{}",
            output.yaml
        );
        assert!(
            output
                .yaml
                .contains("  security:\n    - operatorPasscode: []\n"),
            "{}",
            output.yaml
        );
        let elements = evidence_map(&output.evidence_json);
        assert!(elements.contains_key("/x-static-fallback"));
        assert!(elements.contains_key("/x-static-fallback/summary"));
        assert!(elements.contains_key("/x-static-fallback/security"));
        assert!(elements["/x-static-fallback/summary"]["evidence"] == "inferred");
        assert!(elements["/x-static-fallback/security"]["evidence"] == "cited");
        assert!(!elements.contains_key("/paths/GET ~1*"));
    }

    #[test]
    fn api_key_header_name_overrides_scheme_name_with_documented_fallback() {
        let mut responses = BTreeMap::new();
        responses.insert(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: None,
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: citation("sim/src/server.rs", 10, 10, "StatusCode::OK"),
                description: None,
            },
        );
        let make_route = |path: &str, name: &str, header_name: Option<&str>| RouteFragment {
            task_id: format!("route:GET {path}"),
            method: Method::Get,
            operation_id: None,
            path: path.to_owned(),
            transport: Transport::Http,
            operation_citation: citation("sim/src/server.rs", 1, 1, "route"),
            handler_citation: citation("sim/src/server.rs", 2, 2, "handler"),
            summary: None,
            description: None,
            security: Some(SecurityDraft {
                scheme: "api_key".to_owned(),
                name: name.to_owned(),
                header_name: header_name.map(str::to_owned),
                citation: citation("sim/src/server.rs", 3, 3, "require_api_key"),
            }),
            parameters: Vec::new(),
            request_body: None,
            responses: responses.clone(),
        };
        let routes = [
            // Explicit header_name wins over the scheme component name.
            make_route("/keyed", "operatorKey", Some("X-Operator-Key")),
            // Absent header_name falls back to the scheme component name.
            make_route("/fallback", "X-Fallback-Key", None),
        ];
        let output = emit(&EmitInput::new(&[], &routes, &[])).expect("emit api_key spec");
        assert!(
            output.yaml.contains(
                "    operatorKey:\n      type: \"apiKey\"\n      in: \"header\"\n      name: \"X-Operator-Key\"\n"
            ),
            "{}",
            output.yaml
        );
        assert!(
            output.yaml.contains(
                "    X-Fallback-Key:\n      type: \"apiKey\"\n      in: \"header\"\n      name: \"X-Fallback-Key\"\n"
            ),
            "{}",
            output.yaml
        );
        // The operation still references the scheme by component name.
        assert!(
            output
                .yaml
                .contains("      security:\n        - operatorKey: []\n")
        );
    }

    #[test]
    fn required_request_body_emits_required_true() {
        let schemas = vec![schema_fragment(), request_schema_fragment()];
        let mut route = typed_route();
        route.request_body.as_mut().expect("body").required = true;
        let output = emit(&EmitInput::new(&schemas, &[route], &[])).expect("emit required body");
        assert!(
            output
                .yaml
                .contains("      requestBody:\n        required: true\n        content:\n"),
            "{}",
            output.yaml
        );
    }

    #[test]
    fn property_schema_ref_with_format_is_rejected_by_emitter() {
        let mut schema = schema_fragment();
        schema.properties.insert(
            "child".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::Object,
                format: Some("uuid".to_owned()),
                schema_ref: Some("RunSummary".to_owned()),
                required: false,
                citation: citation("sim/src/domain.rs", 130, 130, "    pub child: Node,"),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
        let error = emit(&EmitInput::new(&[schema], &[], &[])).expect_err("rejected sibling");
        assert!(matches!(
            error,
            EmitError::Fragment(FragmentError::InvalidSchemaRefSibling { ref pointer, ref field })
                if pointer == "properties.child" && field == "format"
        ));
    }

    #[test]
    fn property_schema_ref_with_description_is_rejected_by_emitter() {
        let mut schema = schema_fragment();
        schema.properties.insert(
            "child".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::Object,
                format: None,
                schema_ref: Some("RunSummary".to_owned()),
                required: false,
                citation: citation("sim/src/domain.rs", 130, 130, "    pub child: Node,"),
                description: Some("would be dropped".to_owned()),
                properties: BTreeMap::new(),
                items: None,
            },
        );
        let error = emit(&EmitInput::new(&[schema], &[], &[])).expect_err("rejected sibling");
        assert!(matches!(
            error,
            EmitError::Fragment(FragmentError::InvalidSchemaRefSibling { ref pointer, ref field })
                if pointer == "properties.child" && field == "description"
        ));
    }

    #[test]
    fn body_with_schema_ref_and_inline_properties_is_rejected() {
        let mut route = typed_route();
        let body = route.request_body.as_mut().expect("body");
        body.properties.insert(
            "seed".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::Integer,
                format: None,
                schema_ref: None,
                required: true,
                citation: citation("sim/src/server.rs", 482, 482, "\"seed\": seed"),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
        assert_eq!(
            emit(&EmitInput::new(&[], &[route], &[])),
            Err(EmitError::Fragment(FragmentError::ConflictingBodySchema {
                pointer: "request_body".to_owned(),
            }))
        );
    }

    #[test]
    fn pointer_evidence_from_verified_element_converts() {
        let element = VerifiedElement {
            task_id: "route:GET /health".to_owned(),
            element_kind: ElementKind::Operation,
            pointer: "/paths/GET ~1health".to_owned(),
            citation: Some(citation("sim/src/server.rs", 1, 1, "route")),
            evidence: Evidence::Cited,
            check: crate::io::citation_reader::CitationCheck {
                facts: crate::core::citation::CitationFacts::default(),
                failure: None,
            },
        };
        let converted = PointerEvidence::from(&element);
        assert_eq!(converted.pointer, "/paths/GET ~1health");
        assert_eq!(converted.evidence, Evidence::Cited);
        assert_eq!(converted.citation, element.citation);
    }
    #[test]
    fn conflicting_api_key_header_names_are_rejected_regardless_of_order() {
        let make_route = |path: &str, header_name: &str| {
            let mut route = typed_route();
            route.task_id = format!("route:GET {path}");
            route.method = Method::Get;
            route.path = path.to_owned();
            route.security = Some(SecurityDraft {
                scheme: "api_key".to_owned(),
                name: "shared".to_owned(),
                header_name: Some(header_name.to_owned()),
                citation: citation("sim/src/server.rs", 3, 3, "require_api_key"),
            });
            for response in route.responses.values_mut() {
                response.schema_ref = None;
            }
            route
        };
        let a = make_route("/a", "X-One");
        let b = make_route("/b", "X-Two");
        for routes in [vec![a.clone(), b.clone()], vec![b, a]] {
            let err = emit(&EmitInput::new(&[], &routes, &[])).expect_err("conflict");
            assert!(
                matches!(err, EmitError::ConflictingSecurityScheme { ref name } if name == "shared"),
                "{err:?}"
            );
        }
    }

    #[test]
    fn blank_api_key_header_name_is_rejected() {
        let scheme = SecurityScheme::new(
            "shared",
            "api_key",
            citation("sim/src/server.rs", 3, 3, "require_api_key"),
        )
        .with_header_name("  ");
        let err = emit(&EmitInput::new(&[], &[], &[]).with_security_schemes(&[scheme]))
            .expect_err("blank header");
        assert!(matches!(err, EmitError::InvalidHeaderName { ref name } if name == "shared"));
    }

    #[test]
    fn status_reason_phrase_covers_exact_codes_ranges_classes_and_default() {
        let cases = [
            ("200", "OK"),
            ("2XX", "Successful"),
            ("default", "Default response"),
            ("599", "Server Error"),
            ("100", "Informational"),
            ("zzz", "Response"),
        ];
        for (status, expected) in cases {
            assert_eq!(status_reason_phrase(status), expected, "status {status}");
        }
    }

    #[test]
    fn quote_string_escapes_noncharacters_and_line_separators() {
        let quoted = quote_string("a\u{2028}b\u{2029}c\u{fffe}d\u{ffff}e");
        assert_eq!(quoted, "\"a\\u2028b\\u2029c\\ufffed\\uffffe\"");
        assert!(!quoted.contains('\u{2028}'));
        assert!(!quoted.contains('\u{fffe}'));
    }

    #[test]
    fn emits_servers_block_and_rejects_invalid_server_urls() {
        let output = emit(
            &EmitInput::new(&[], &[], &[])
                .with_servers(["https://api.example.com/v1", "http://localhost:8080"]),
        )
        .expect("emit servers");
        assert!(
            output.yaml.contains(
                "servers:\n  - url: \"https://api.example.com/v1\"\n  - url: \"http://localhost:8080\"\n"
            ),
            "{}",
            output.yaml
        );
        let without = emit(&EmitInput::new(&[], &[], &[])).expect("emit without servers");
        assert!(!without.yaml.contains("servers:"), "{}", without.yaml);

        for invalid in [
            "api.example.com",
            "/relative/path",
            "ftp://example.com",
            "http:example.com",
            "http://",
            "http:///",
            "http:///example.com",
            "https:///path",
            "http://\\example.com",
            "",
            "   ",
            " https://api.example.com",
            "https://api.example.com ",
            "https://api.example.com\t/v1",
            "https://api.example.com\n",
            "https://api.example.com/v1\r",
            "https://api.example.com/\u{0000}v1",
            "https://api.example.com/\u{0007}v1",
        ] {
            let err = emit(&EmitInput::new(&[], &[], &[]).with_servers([invalid]))
                .expect_err("invalid server URL must fail");
            assert!(
                matches!(err, EmitError::InvalidServerUrl { ref url, .. } if url == invalid),
                "{invalid:?}: {err:?}"
            );
        }
        assert!(validate_server_url("https://api.example.com/v1").is_ok());
        assert!(validate_server_url("http://localhost:8080").is_ok());
        assert!(validate_server_url("HTTPS://API.EXAMPLE.COM/V1").is_ok());
    }

    #[test]
    fn parameter_pattern_is_emitted_into_the_parameter_schema() {
        let mut route = inline_route();
        route.parameters[0].pattern = Some(r"\d+".to_owned());
        let output = emit(&EmitInput::new(&[], &[route], &[])).expect("emit");
        assert!(
            output.yaml.contains("pattern: \"\\\\d+\"\n"),
            "{}",
            output.yaml
        );
    }

    #[test]
    fn emitter_rejects_unnormalized_and_unexpressible_paths() {
        let mut unnormalized = typed_route();
        unnormalized.path = "/api/runs/:id".to_owned();
        unnormalized.task_id = "route:POST /api/runs/:id".to_owned();
        let err = emit(&EmitInput::new(&[], &[unnormalized], &[]))
            .expect_err("colon placeholder must be normalized first");
        assert!(
            matches!(err, EmitError::UnnormalizedPath { ref path, ref normalized, .. }
                if path == "/api/runs/:id" && normalized == "/api/runs/{id}"),
            "{err:?}"
        );

        let mut wildcard = typed_route();
        wildcard.path = "/files/*rest".to_owned();
        wildcard.task_id = "route:POST /files/*rest".to_owned();
        let err =
            emit(&EmitInput::new(&[], &[wildcard], &[])).expect_err("wildcard cannot be emitted");
        assert!(
            matches!(err, EmitError::UnsupportedPathTemplate { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn emitter_rejects_path_parameter_mismatches() {
        let mut missing = inline_route();
        missing.path = "/api/runs/{id}/{other}".to_owned();
        missing.task_id = "route:GET /api/runs/{id}/{other}".to_owned();
        let err = emit(&EmitInput::new(&[], &[missing], &[])).expect_err("missing other");
        match err {
            EmitError::PathParameterMismatch {
                missing,
                undeclared,
                duplicate,
                ..
            } => {
                assert_eq!(missing, ["other"]);
                assert!(undeclared.is_empty());
                assert!(duplicate.is_empty());
            }
            other => panic!("expected PathParameterMismatch, got {other:?}"),
        }

        let mut undeclared = typed_route();
        undeclared.parameters = vec![ParameterDraft {
            constraints: crate::core::fragment::Constraints::default(),
            name: "id".to_owned(),
            location: ParameterLocation::Path,
            required: true,
            schema_type: SchemaType::String,
            format: None,
            pattern: None,
            citation: citation("sim/src/server.rs", 521, 521, "Path(id): Path<String>"),
            description: None,
        }];
        let err = emit(&EmitInput::new(&[], &[undeclared], &[])).expect_err("undeclared id");
        match err {
            EmitError::PathParameterMismatch { undeclared, .. } => {
                assert_eq!(undeclared, ["id"]);
            }
            other => panic!("expected PathParameterMismatch, got {other:?}"),
        }

        let mut duplicate = inline_route();
        duplicate.parameters.push(duplicate.parameters[0].clone());
        let err = emit(&EmitInput::new(&[], &[duplicate], &[])).expect_err("duplicate id");
        match err {
            EmitError::PathParameterMismatch { duplicate, .. } => {
                assert_eq!(duplicate, ["id"]);
            }
            other => panic!("expected PathParameterMismatch, got {other:?}"),
        }
    }
}
