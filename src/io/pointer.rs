//! Canonical JSON Pointer (RFC 6901) identity seam shared by T4.1/T4.3.
//!
//! `core::merge` identifies elements by an opaque `Pointer = u64`; the
//! mapping from canonical RFC 6901 pointer strings to those identities (and
//! back) lives here so assembly (`io::openapi_emit`, T4.1) and fragment
//! submission (`app`, T4.3) agree on one spelling and one collision
//! discipline.
//!
//! # Canonical pointer spelling
//!
//! There is exactly ONE spelling per element, and every reference token is
//! escaped with [`escape_token`] (`~` → `~0`, `/` → `~1`):
//!
//! - **Schema elements** live under `/components/schemas/{name}`:
//!   - `/components/schemas/{name}` — the schema declaration itself;
//!   - `/components/schemas/{name}/description` — its optional description;
//!   - `/enum/{index}`, `/pattern` and the bounds (`/minimum`, `/maxLength`,
//!     ...) — the constraints of a schema, property, header or parameter,
//!     directly under its pointer;
//!   - `/components/schemas/{name}/properties/{property}` — one property;
//!   - nested object fields append `/properties/{property}`;
//!   - array item schemas append `/items`.
//! - **Security scheme elements** live under
//!   `/components/securitySchemes/{name}` (lifted from verified route
//!   `security` requirements and extra scheme declarations).
//! - **Route elements** live under `/paths/{method+path}`, where the single
//!   operation reference token is the canonical target key
//!   `{METHOD} {path}` (for example `POST /api/runs`), escaped:
//!   `/paths/POST ~1api~1runs`. Sub-pointers append one reference token per
//!   OpenAPI field:
//!   - `/parameters/{index}`
//!   - `/requestBody`
//!   - `/responses/{status}` (status key as declared: `200`, `default`, ...)
//!   - `/responses/{status}/headers/{header}`
//!   - `/security`
//!   - `/summary`, `/description`
//!   - inline request/response object fields extend the route scheme with
//!     `/properties/{property}` (and nested `/properties/...` / `/items`)
//!     beneath `/requestBody` or `/responses/{status}`;
//!   - nested header fields extend `/responses/{status}/headers/{header}`
//!     with `/properties/{property}` (and nested `/properties/...` /
//!     `/items`).
//!
//! In the schema scheme, `{name}`/`{property}` stand for the escaped
//! schema/property name, not literal braces.
//!
//! # Static fallback convention
//!
//! The rust-axum adapter still reports an axum `.fallback(...)` /
//! `.fallback_service(...)` catch-all route under the literal path `/*`
//! (`FALLBACK_PATH`) with transport `static_fallback`, so the normal route
//! task can be claimed and drafted. Assembly does **not** emit it under
//! `paths["/*"]`: a route fragment whose transport is `static_fallback` and
//! path is `/*` is emitted as the top-level `x-static-fallback` object at
//! `/x-static-fallback` (with method/path/transport metadata and the
//! operation fields beneath it). Its canonical pointer is therefore
//! `/x-static-fallback`, with children such as
//! `/x-static-fallback/responses/200` and
//! `/x-static-fallback/responses/200/properties/...`.
//!
//! # Identity and collision discipline
//!
//! [`pointer_id`] is FNV-1a over the exact canonical spelling, the same
//! discipline as `adapters::route_path_identity`: in-process and stable
//! across releases, but a 64-bit hash is not collision-free. Callers that
//! map pointers into `core::merge`'s `Pointer = u64` and back MUST keep a
//! bidirectional [`PointerRegistry`] for the run and treat a collision
//! between two different canonical spellings as an error
//! ([`PointerError::Collision`]) rather than silently merging two elements.

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use crate::core::discovery::Transport;
use crate::core::evidence::ElementKind;
use crate::core::fragment::{
    Bound, Citation, Cited, Constraint, Constraints, DraftFragment, PropertyDraft, RouteFragment,
    SchemaFragment,
};
use crate::core::gap_summary::rebase;
use crate::core::path_template::normalize_path_template;

/// Failure of a pointer spelling or pointer identity operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PointerError {
    /// Two distinct canonical pointer spellings hash to the same 64-bit
    /// identity; the registry refuses to conflate them.
    Collision {
        /// The new spelling that collided.
        pointer: String,
        /// The spelling that already owns the identity.
        existing: String,
    },
    /// A reference token contains a `~` not followed by `0` or `1`
    /// (malformed RFC 6901 escape).
    InvalidEscape {
        /// The rejected reference token.
        token: String,
    },
}

impl fmt::Display for PointerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Collision { pointer, existing } => write!(
                f,
                "pointer identity collision between {pointer:?} and {existing:?}"
            ),
            Self::InvalidEscape { token } => {
                write!(f, "invalid RFC 6901 escape in reference token {token:?}")
            }
        }
    }
}

impl std::error::Error for PointerError {}

/// Deterministic 64-bit identity of a canonical RFC 6901 pointer string:
/// FNV-1a over its bytes.
///
/// `pointer` must already be in the canonical spelling documented in the
/// module docs (build it with [`schema_pointer`], [`route_pointer`], and
/// [`append_token`]); the hash is computed over the string as given. See the
/// module docs for the collision assumption and why callers keep a
/// [`PointerRegistry`].
#[must_use]
pub fn pointer_id(pointer: &str) -> u64 {
    const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = FNV_OFFSET_BASIS;
    for byte in pointer.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// Escape one RFC 6901 reference token: `~` becomes `~0`, then `/` becomes
/// `~1`.
#[must_use]
pub fn escape_token(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    for ch in token.chars() {
        match ch {
            '~' => out.push_str("~0"),
            '/' => out.push_str("~1"),
            other => out.push(other),
        }
    }
    out
}

/// Inverse of [`escape_token`]: `~1` becomes `/` and `~0` becomes `~`.
///
/// A `~` followed by anything other than `0` or `1` is rejected with
/// [`PointerError::InvalidEscape`] (fail closed).
pub fn unescape_token(token: &str) -> Result<String, PointerError> {
    let mut out = String::with_capacity(token.len());
    let mut chars = token.chars();
    while let Some(ch) = chars.next() {
        if ch != '~' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('0') => out.push('~'),
            Some('1') => out.push('/'),
            _ => {
                return Err(PointerError::InvalidEscape {
                    token: token.to_owned(),
                });
            }
        }
    }
    Ok(out)
}

/// Append one escaped reference token to a pointer:
/// `append_token("/components/schemas/Run", "properties")` →
/// `/components/schemas/Run/properties`.
#[must_use]
pub fn append_token(pointer: &str, token: &str) -> String {
    let mut out = String::with_capacity(pointer.len() + 1 + token.len());
    out.push_str(pointer);
    out.push('/');
    out.push_str(&escape_token(token));
    out
}

/// Canonical pointer of a shared component schema declaration:
/// `/components/schemas/{name}`.
#[must_use]
pub fn schema_pointer(name: &str) -> String {
    append_token(
        &append_token(&append_token("", "components"), "schemas"),
        name,
    )
}

/// Canonical pointer of a lifted security scheme component:
/// `/components/securitySchemes/{name}`.
#[must_use]
pub fn security_scheme_pointer(name: &str) -> String {
    append_token(
        &append_token(&append_token("", "components"), "securitySchemes"),
        name,
    )
}

/// Canonical pointer of a route operation: `/paths/{METHOD} {path}` with the
/// operation target key escaped as one RFC 6901 reference token (for example
/// `POST /api/runs` → `/paths/POST ~1api~1runs`).
///
/// Static-fallback route fragments (`transport = static_fallback`, path
/// `/*`) do **not** use this spelling: they emit under the top-level
/// `x-static-fallback` extension at `/x-static-fallback` (see
/// [`static_fallback_pointer`] and [`route_fragment_pointer`]).
#[must_use]
pub fn route_pointer(method: &str, path: &str) -> String {
    let operation = format!("{method} {path}");
    append_token(&append_token("", "paths"), &operation)
}

/// Canonical catch-all path spelled by the adapters for an axum fallback.
pub const STATIC_FALLBACK_PATH: &str = "/*";

/// Canonical pointer of the top-level `x-static-fallback` extension
/// (`/x-static-fallback`); sub-elements append `/summary`, `/description`,
/// `/parameters/{index}`, `/requestBody`, `/responses/{status}`,
/// `/responses/{status}/headers/{header}`, `/security`, and inline
/// `/properties/...` / `/items` exactly like a route operation pointer.
pub const STATIC_FALLBACK_POINTER: &str = "/x-static-fallback";

/// Canonical pointer of the top-level `x-static-fallback` object.
#[must_use]
pub fn static_fallback_pointer() -> String {
    STATIC_FALLBACK_POINTER.to_owned()
}

/// Whether a route fragment is the canonical static fallback: transport
/// `static_fallback` with path `/*`.
#[must_use]
pub fn is_static_fallback_route(route: &RouteFragment) -> bool {
    route.transport == Transport::StaticFallback && route.path == STATIC_FALLBACK_PATH
}

/// Canonical pointer base of a route fragment: `/x-static-fallback` for the
/// canonical static fallback, otherwise `/paths/{METHOD} {path}`.
#[must_use]
pub fn route_fragment_pointer(route: &RouteFragment) -> String {
    if is_static_fallback_route(route) {
        static_fallback_pointer()
    } else {
        route_pointer(route.method.as_str(), &route.path)
    }
}

/// The path that `assemble` emits for a stored route path: the OpenAPI template
/// (`/items/:id` becomes `/items/{id}`), or the path itself when no template can
/// express it, in which case the route is not emitted.
#[must_use]
pub fn emitted_path(path: &str) -> String {
    let template = normalize_path_template(path);
    if template.is_expressible() {
        template.path
    } else {
        path.to_owned()
    }
}

/// The stored spellings of a pointer that names an emitted route, for the given
/// stored `METHOD /path` keys. Empty when the workspace stores the same pointer.
///
/// The contract and its evidence say `/paths/GET ~1items~1{id}` where the
/// workspace stores `/paths/GET ~1items~1:id` (issue #158).
#[must_use]
pub fn stored_spellings<'a>(
    pointer: &str,
    route_keys: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    let mut spellings: Vec<String> = route_keys
        .into_iter()
        .filter_map(|key| {
            let (method, path) = key.split_once(' ')?;
            let emitted = emitted_path(path);
            if emitted == path {
                return None;
            }
            let method = method.to_uppercase();
            rebase(
                &route_pointer(&method, &emitted),
                &route_pointer(&method, path),
                pointer,
            )
        })
        .collect();
    spellings.sort();
    spellings.dedup();
    spellings
}

/// Bidirectional map between canonical pointer spellings and their 64-bit
/// identities, with collision detection.
///
/// Same discipline as the route-path identity contract: [`Self::intern`]
/// returns the existing identity for a known spelling, allocates the FNV-1a
/// identity for a new spelling, and returns [`PointerError::Collision`] when
/// a new spelling hashes to an identity already owned by a different
/// spelling. [`Self::spelling`] is the reverse lookup `core::merge` needs to
/// emit the JSON Pointer for an assembled `Pointer`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PointerRegistry {
    by_pointer: HashMap<String, u64>,
    by_id: HashMap<u64, String>,
}

impl PointerRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Intern `pointer`, returning its stable identity.
    ///
    /// Re-interning the same spelling is idempotent. A different spelling
    /// that hashes to an already-owned identity fails with
    /// [`PointerError::Collision`].
    pub fn intern(&mut self, pointer: &str) -> Result<u64, PointerError> {
        if let Some(id) = self.by_pointer.get(pointer) {
            return Ok(*id);
        }
        let id = pointer_id(pointer);
        if let Some(existing) = self.by_id.get(&id)
            && existing != pointer
        {
            return Err(PointerError::Collision {
                pointer: pointer.to_owned(),
                existing: existing.clone(),
            });
        }
        self.by_pointer.insert(pointer.to_owned(), id);
        self.by_id.insert(id, pointer.to_owned());
        Ok(id)
    }

    /// The identity of `pointer`, if it has been interned.
    #[must_use]
    pub fn id_of(&self, pointer: &str) -> Option<u64> {
        self.by_pointer.get(pointer).copied()
    }

    /// The canonical spelling that owns `id`, if any.
    #[must_use]
    pub fn spelling(&self, id: u64) -> Option<&str> {
        self.by_id.get(&id).map(String::as_str)
    }

    /// Number of interned pointers.
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_pointer.len()
    }

    /// Whether no pointer has been interned.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_pointer.is_empty()
    }
}

/// One flattened element of a [`DraftFragment`], in deterministic fragment
/// order.
///
/// This is the shared seam between `app` submission (T4.3, which assigns
/// evidence from the citation gate) and `core::merge` / `io::openapi_emit`
/// assembly (T4.1, which joins pointer entries into the canonical table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FragmentElement {
    /// Canonical pointer spelling (see the module docs).
    pub pointer: String,
    /// Element kind at this pointer, when the fragment alone determines it.
    ///
    /// `None` for the schema declaration and its properties/items: whether a
    /// schema property is a `requestField` or a `responseField` depends on
    /// the referencing operation (T4.3 decides at the use site). Description
    /// annotations are `Some(ElementKind::Description)`.
    pub kind: Option<ElementKind>,
    /// The element's citation, when it carries one. Descriptions are uncited
    /// (inferred-only under a verified parent).
    pub citation: Option<Citation>,
    /// Canonical pointer spelling of the `$ref` target
    /// (`/components/schemas/{name}`), when the element references a shared
    /// schema (route `request_body` / response `schema_ref`).
    pub ref_target: Option<String>,
    /// The allowed value, the bound or the pattern that this element is.
    pub constraint: Option<ElementConstraint>,
}

/// A constraint and the element that it is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementConstraint {
    /// The pointer of the constrained element.
    pub parent: String,
    /// What the citation has to show.
    pub constraint: Constraint,
}

/// Flatten a [`DraftFragment`] into its canonical pointer entries.
///
/// Schema fragments are flattened completely (declaration, description,
/// properties, nested properties, array items); their structural elements
/// carry `kind: None` because the kind depends on the use site. Route
/// fragments are flattened completely with concrete element kinds
/// (`Operation`, `Param`, `RequestField`, `ResponseField`, `StatusCode`,
/// `Header`, `Security`, `Description`) and `$ref` targets.
#[must_use]
pub fn flatten_fragment(fragment: &DraftFragment) -> Vec<FragmentElement> {
    match fragment {
        DraftFragment::Schema(schema) => flatten_schema_fragment(schema),
        DraftFragment::Route(route) => flatten_route_fragment(route),
    }
}

/// Flatten a route fragment into its canonical pointer entries, in
/// deterministic order:
///
/// 1. the operation (`/paths/{METHOD} {path}`, or `/x-static-fallback` for
///    the canonical static fallback);
/// 2. optional `summary` / `description` annotations (uncited);
/// 3. parameters in declared order (`/parameters/{index}`) plus their
///    optional descriptions;
/// 4. optional request body (`/requestBody`) plus its description and inline
///    `/properties/...` fields (and nested `/properties/...` / `/items`);
/// 5. responses in status-key order (`/responses/{status}`) plus their
///    descriptions, `/headers/{header}` subtrees (including nested header
///    fields), inline `/properties/...` fields, and the `/items` of a list;
/// 6. optional `security` requirement (`/security`).
///
/// `ref_target` is populated with the canonical schema pointer for a
/// `schema_ref` on the request body, a response or the entries of a list. The handler citation is
/// supporting context and is not a separate pointer element.
#[must_use]
pub fn flatten_route_fragment(route: &RouteFragment) -> Vec<FragmentElement> {
    let base = route_fragment_pointer(route);
    let mut out = Vec::new();
    out.push(FragmentElement {
        pointer: base.clone(),
        kind: Some(ElementKind::Operation),
        citation: Some(route.operation_citation.clone()),
        ref_target: None,
        constraint: None,
    });
    if route.summary.is_some() {
        out.push(annotation_element(&base, "summary"));
    }
    if route.description.is_some() {
        out.push(annotation_element(&base, "description"));
    }
    if !route.parameters.is_empty() {
        let params = append_token(&base, "parameters");
        for (index, parameter) in route.parameters.iter().enumerate() {
            let pointer = append_token(&params, &index.to_string());
            out.push(FragmentElement {
                pointer: pointer.clone(),
                kind: Some(ElementKind::Param),
                citation: Some(parameter.citation.clone()),
                ref_target: None,
                constraint: None,
            });
            if parameter.description.is_some() {
                out.push(description_element(&pointer));
            }
            flatten_constraints(
                &pointer,
                Some(ElementKind::Param),
                &parameter.constraints,
                None,
                &mut out,
            );
        }
    }
    if let Some(body) = &route.request_body {
        let pointer = append_token(&base, "requestBody");
        out.push(FragmentElement {
            pointer: pointer.clone(),
            kind: Some(ElementKind::RequestField),
            citation: Some(body.citation.clone()),
            ref_target: body.schema_ref.as_deref().map(schema_pointer),
            constraint: None,
        });
        if body.description.is_some() {
            out.push(description_element(&pointer));
        }
        if !body.properties.is_empty() {
            let properties = append_token(&pointer, "properties");
            for (name, property) in &body.properties {
                flatten_typed_property(
                    append_token(&properties, name),
                    property,
                    ElementKind::RequestField,
                    &mut out,
                );
            }
        }
        if let Some(items) = &body.items {
            flatten_typed_property(
                append_token(&pointer, "items"),
                items,
                ElementKind::RequestField,
                &mut out,
            );
        }
    }
    let responses = append_token(&base, "responses");
    for (status, response) in &route.responses {
        let pointer = append_token(&responses, status);
        out.push(FragmentElement {
            pointer: pointer.clone(),
            kind: Some(ElementKind::StatusCode),
            citation: Some(response.citation.clone()),
            ref_target: response.schema_ref.as_deref().map(schema_pointer),
            constraint: None,
        });
        if response.description.is_some() {
            out.push(description_element(&pointer));
        }
        if !response.headers.is_empty() {
            let headers = append_token(&pointer, "headers");
            for (name, header) in &response.headers {
                flatten_typed_property(
                    append_token(&headers, name),
                    header,
                    ElementKind::Header,
                    &mut out,
                );
            }
        }
        if !response.properties.is_empty() {
            let properties = append_token(&pointer, "properties");
            for (name, property) in &response.properties {
                flatten_typed_property(
                    append_token(&properties, name),
                    property,
                    ElementKind::ResponseField,
                    &mut out,
                );
            }
        }
        if let Some(items) = &response.items {
            flatten_typed_property(
                append_token(&pointer, "items"),
                items,
                ElementKind::ResponseField,
                &mut out,
            );
        }
        if let Some(sse) = &response.sse {
            let sse_base = append_token(&pointer, "x-nasca-sse");
            if sse.description.is_some() {
                out.push(description_element(&sse_base));
            }
            let events_base = append_token(&sse_base, "events");
            for event in &sse.events {
                let ev_pointer = append_token(&events_base, &event.name);
                out.push(FragmentElement {
                    pointer: ev_pointer.clone(),
                    kind: Some(ElementKind::ResponseField),
                    citation: Some(event.citation.clone()),
                    ref_target: event.schema_ref.as_deref().map(schema_pointer),
                    constraint: None,
                });
                if event.description.is_some() {
                    out.push(description_element(&ev_pointer));
                }
                if !event.properties.is_empty() {
                    let properties = append_token(&ev_pointer, "properties");
                    for (name, property) in &event.properties {
                        flatten_typed_property(
                            append_token(&properties, name),
                            property,
                            ElementKind::ResponseField,
                            &mut out,
                        );
                    }
                }
            }
            if let Some(heartbeat) = &sse.heartbeat {
                out.push(FragmentElement {
                    pointer: append_token(&sse_base, "heartbeat"),
                    kind: Some(ElementKind::ResponseField),
                    citation: Some(heartbeat.citation.clone()),
                    ref_target: None,
                    constraint: None,
                });
            }
            if sse.last_event_id_reconnect
                && let Some(reconnect_citation) = &sse.reconnect_citation
            {
                out.push(FragmentElement {
                    pointer: append_token(&sse_base, "reconnect"),
                    kind: Some(ElementKind::Header),
                    citation: Some(reconnect_citation.clone()),
                    ref_target: None,
                    constraint: None,
                });
            }
        }
    }
    let security = route.all_security();
    if security.len() == 1 {
        out.push(FragmentElement {
            pointer: append_token(&base, "security"),
            kind: Some(ElementKind::Security),
            citation: Some(security[0].citation.clone()),
            ref_target: None,
            constraint: None,
        });
    } else if security.len() > 1 {
        let sec_base = append_token(&base, "security");
        for (index, item) in security.into_iter().enumerate() {
            out.push(FragmentElement {
                pointer: append_token(&sec_base, &index.to_string()),
                kind: Some(ElementKind::Security),
                citation: Some(item.citation.clone()),
                ref_target: None,
                constraint: None,
            });
        }
    }
    out
}

/// Flatten a schema fragment into its canonical pointer entries:
/// declaration, optional description, and every property/item subtree.
#[must_use]
pub fn flatten_schema_fragment(schema: &SchemaFragment) -> Vec<FragmentElement> {
    let base = schema_pointer(&schema.name);
    let mut out = Vec::new();
    out.push(FragmentElement {
        pointer: base.clone(),
        kind: None,
        citation: Some(schema.citation.clone()),
        ref_target: None,
        constraint: None,
    });
    if schema.description.is_some() {
        out.push(description_element(&base));
    }
    flatten_constraints(&base, None, &schema.constraints, None, &mut out);
    if !schema.properties.is_empty() {
        let properties = append_token(&base, "properties");
        for (name, property) in &schema.properties {
            flatten_property(append_token(&properties, name), property, &mut out);
        }
    }
    out
}

fn flatten_property(pointer: String, property: &PropertyDraft, out: &mut Vec<FragmentElement>) {
    flatten_property_with_kind(pointer, property, None, out);
}

fn flatten_typed_property(
    pointer: String,
    property: &PropertyDraft,
    kind: ElementKind,
    out: &mut Vec<FragmentElement>,
) {
    flatten_property_with_kind(pointer, property, Some(kind), out);
}

fn flatten_property_with_kind(
    pointer: String,
    property: &PropertyDraft,
    kind: Option<ElementKind>,
    out: &mut Vec<FragmentElement>,
) {
    out.push(FragmentElement {
        pointer: pointer.clone(),
        kind,
        citation: Some(property.citation.clone()),
        ref_target: property.schema_ref.as_deref().map(schema_pointer),
        constraint: None,
    });
    if property.description.is_some() {
        out.push(description_element(&pointer));
    }
    flatten_constraints(
        &pointer,
        kind,
        &property.constraints,
        property.pattern.as_deref(),
        out,
    );
    if !property.properties.is_empty() {
        let properties = append_token(&pointer, "properties");
        for (name, nested) in &property.properties {
            flatten_property_with_kind(append_token(&properties, name), nested, kind, out);
        }
    }
    if let Some(items) = &property.items {
        flatten_property_with_kind(append_token(&pointer, "items"), items, kind, out);
    }
}

/// The status of the response whose body `pointer` is, with how many `/items`
/// follow it. Such an element has no name of its own, unlike a property.
#[must_use]
pub fn response_body_status(pointer: &str) -> Option<(String, usize)> {
    let mut tokens = pointer.split('/').skip(1);
    if tokens.next()? == "paths" {
        tokens.next()?;
    }
    if tokens.next()? != "responses" {
        return None;
    }
    let status = unescape_token(tokens.next()?).ok()?;
    let mut depth = 0;
    for token in tokens {
        if token != "items" {
            return None;
        }
        depth += 1;
    }
    Some((status, depth))
}

/// How many `/items` segments follow `/requestBody` when `pointer` denotes
/// the request body (`0`) or the unnamed entries of a list request body
/// (`1`, `2`, ...). Returns `None` for named properties under `/requestBody`
/// or any non-request-body pointer.
#[must_use]
pub fn request_body_items_depth(pointer: &str) -> Option<usize> {
    let mut tokens = pointer.split('/').skip(1);
    match tokens.next()? {
        "paths" => {
            tokens.next()?;
        }
        "x-static-fallback" => {}
        _ => return None,
    }
    if tokens.next()? != "requestBody" {
        return None;
    }
    let mut depth = 0;
    for token in tokens {
        if token != "items" {
            return None;
        }
        depth += 1;
    }
    Some(depth)
}

/// The pointer of an allowed value: `{element}/enum/{index}`.
#[must_use]
pub fn enum_value_pointer(element: &str, index: usize) -> String {
    append_token(&append_token(element, "enum"), &index.to_string())
}

/// Whether `pointer` is the evidence pointer of an allowed value, a bound or a
/// pattern, and not of an element that happens to have such a name.
#[must_use]
pub fn is_constraint_pointer(pointer: &str) -> bool {
    let mut tokens = pointer.split('/').skip(1);
    // `/components/schemas/X`, or `/paths/X`
    match tokens.next() {
        Some("components") => drop(tokens.nth(1)),
        _ => drop(tokens.next()),
    }
    while let Some(token) = tokens.next() {
        match token {
            "requestBody" | "items" | "x-nasca-sse" => {}
            "properties" | "headers" | "responses" | "parameters" | "events" => {
                let _ = tokens.next();
            }
            "enum" => return tokens.next().is_some() && tokens.next().is_none(),
            _ => {
                let known = token == "pattern" || Bound::ALL.iter().any(|b| b.keyword() == token);
                return known && tokens.next().is_none();
            }
        }
    }
    false
}

/// `{element}/enum/{index}`, `{element}/{bound}` and `{element}/pattern`.
pub(crate) fn flatten_constraints(
    parent: &str,
    kind: Option<ElementKind>,
    constraints: &Constraints,
    pattern: Option<&Cited<String>>,
    out: &mut Vec<FragmentElement>,
) {
    let mut push = |pointer: String, citation: &Citation, constraint: Constraint| {
        out.push(FragmentElement {
            pointer,
            kind,
            citation: Some(citation.clone()),
            ref_target: None,
            constraint: Some(ElementConstraint {
                parent: parent.to_owned(),
                constraint,
            }),
        });
    };
    for (index, value) in constraints.values.iter().enumerate() {
        push(
            enum_value_pointer(parent, index),
            &value.citation,
            Constraint::Value(value.value.clone()),
        );
    }
    if let Some(pattern) = pattern {
        push(
            append_token(parent, "pattern"),
            &pattern.citation,
            Constraint::Pattern(pattern.value.clone()),
        );
    }
    for (bound, value) in constraints.bounds() {
        push(
            append_token(parent, bound.keyword()),
            &value.citation,
            Constraint::Bound(bound, value.value.clone()),
        );
    }
}

fn description_element(pointer: &str) -> FragmentElement {
    FragmentElement {
        pointer: append_token(pointer, "description"),
        kind: Some(ElementKind::Description),
        citation: None,
        ref_target: None,
        constraint: None,
    }
}

/// An uncited route annotation (`summary` or `description`) under the
/// operation pointer.
fn annotation_element(base: &str, token: &str) -> FragmentElement {
    FragmentElement {
        pointer: append_token(base, token),
        kind: Some(ElementKind::Description),
        citation: None,
        ref_target: None,
        constraint: None,
    }
}

/// Flatten the properties of a schema fragment keyed by canonical pointer
/// spelling, for callers that need lookup rather than order.
#[must_use]
pub fn flatten_schema_fragment_by_pointer(
    schema: &SchemaFragment,
) -> BTreeMap<String, FragmentElement> {
    flatten_schema_fragment(schema)
        .into_iter()
        .map(|element| (element.pointer.clone(), element))
        .collect()
}

#[cfg(test)]
mod tests;
