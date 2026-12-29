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
    ApiKeyLocation, Citation, Cited, Constraints, EnumValue, FragmentError, ParameterDraft,
    ParameterLocation, PropertyDraft, RequestBodyDraft, ResponseDraft, RouteFragment,
    SchemaFragment, SchemaType, SecurityDraft, SourceKind,
};
use crate::core::path_template::normalize_path_template;
use crate::examples::HiddenValue;
use crate::io::citation_reader::{MAX_SPAN_LINE_DIFF, VerifiedElement};
pub use crate::io::pointer::security_scheme_pointer;
use crate::io::pointer::{
    append_token, enum_value_pointer, escape_token, is_static_fallback_route, route_pointer,
    schema_pointer, static_fallback_pointer,
};

mod emit;
mod emitter;
mod operations;
mod render;
mod types;

use emit::*;
pub use emit::{emit, json_schema_type_array, status_reason_phrase, validate_server_url};
use emitter::*;
use render::*;
pub use render::{EVIDENCE_FORMAT_VERSION, EVIDENCE_SCHEMA_URL, OBSERVED_EXAMPLE};
pub use types::{
    EmitError, EmitInput, EmitOutput, EvidenceProvenance, PointerEvidence, SecurityScheme,
};

#[cfg(test)]
mod tests;
