//! Typed `DraftFragment` JSON contract (blueprint §5).
//!
//! Models never submit raw OpenAPI YAML. They submit one of two typed
//! `DraftFragment` variants — `schema` (Phase 1.5 shared component schemas)
//! or `route` (Phase 2 per-operation fragments referencing schemas by
//! `schema_ref`) — and every structural element carries its own citation.
//!
//! This module is 100% pure: zero I/O, zero HTTP, zero filesystem access. It
//! defines the contract shape, serde mapping for the core enums, and
//! contract-level validation. The deterministic citation gate itself lives in
//! [`crate::core::citation`] and [`crate::io::citation_reader`].
//!
//! # JSON mapping
//!
//! - `source_kind`: `"llm_draft" | "deterministic_static"` maps to
//!   [`SourceKind`].
//! - `method`: `"GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" |
//!   "OPTIONS"` maps to [`Method`] (case-insensitive on input, uppercase on
//!   output).
//! - `transport`: `"http" | "sse" | "websocket" | "static_fallback"` maps to
//!   [`Transport`].
//! - `schema_type`: `"string" | "integer" | "number" | "boolean" | "array" |
//!   "object" | "null"` maps to [`SchemaType`].
//!
//! Inline object fields on a schema property, request body, or response use
//! the same [`PropertyDraft`] shape as top-level schema properties, and each
//! property carries its own citation. Inline fields are always verified as
//! `LlmDraft` (`cited`), never trusted as adapter-derived `static`.

mod enums;
mod route;
mod schema;
mod types;

pub use self::enums::{FragmentError, FragmentKind};
pub use self::route::{
    DraftFragment, RouteFragment, description_allowed, description_evidence,
    inline_field_source_kind, is_valid_route_path,
};
pub use self::schema::{
    ApiKeyLocation, HeaderDraft, ParameterDraft, ParameterLocation, PropertyDraft,
    RequestBodyDraft, ResponseDraft, SchemaFragment, SecurityDraft,
};
pub use self::types::{Bound, Citation, Cited, Constraint, Constraints, EnumValue, SchemaType};
pub use crate::core::citation::SourceKind;

#[cfg(test)]
use self::route::*;
#[cfg(test)]
use crate::core::discovery::{DiscoverySource, Method, Transport};
#[cfg(test)]
use crate::core::evidence::Evidence;
#[cfg(test)]
use crate::core::probe::PrimType;

#[cfg(test)]
mod tests;
