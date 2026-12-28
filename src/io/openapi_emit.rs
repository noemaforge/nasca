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
mod tests;
