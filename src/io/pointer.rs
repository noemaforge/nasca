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
    }
    if let Some(security) = &route.security {
        out.push(FragmentElement {
            pointer: append_token(&base, "security"),
            kind: Some(ElementKind::Security),
            citation: Some(security.citation.clone()),
            ref_target: None,
            constraint: None,
        });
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
            "requestBody" | "items" => {}
            "properties" | "headers" | "responses" | "parameters" => drop(tokens.next()),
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
mod tests {
    use super::*;
    use crate::core::fragment::SchemaType;
    use crate::core::fragment::SourceKind;

    fn citation(file: &str, line: u32) -> Citation {
        Citation {
            file: file.to_owned(),
            start_line: line,
            end_line: line,
            snippet: "snippet".to_owned(),
        }
    }

    #[test]
    fn only_a_response_body_and_its_entries_have_a_body_status() {
        for (pointer, expected) in [
            ("/paths/GET ~1a/responses/200", Some(("200", 0))),
            ("/paths/GET ~1a/responses/200/items", Some(("200", 1))),
            (
                "/x-static-fallback/responses/default/items/items",
                Some(("default", 2)),
            ),
            ("/paths/GET ~1a/responses/200/items/properties/id", None),
            ("/paths/GET ~1a/responses/200/headers/items", None),
            ("/paths/GET ~1a/responses/200/properties/items", None),
            ("/paths/GET ~1a/requestBody/items", None),
            ("/components/schemas/responses/properties/items", None),
            (
                "/components/schemas/A/properties/responses/properties/items",
                None,
            ),
        ] {
            let expected =
                expected.map(|(status, depth): (&str, usize)| (status.to_owned(), depth));
            assert_eq!(response_body_status(pointer), expected, "{pointer}");
        }
    }

    #[test]
    fn token_escaping_roundtrips_and_rejects_malformed() {
        assert_eq!(escape_token("a/b~c"), "a~1b~0c");
        assert_eq!(escape_token("plain"), "plain");
        assert_eq!(unescape_token("a~1b~0c").expect("unescape"), "a/b~c");
        assert_eq!(unescape_token("plain").expect("unescape"), "plain");
        assert_eq!(
            unescape_token("bad~2escape"),
            Err(PointerError::InvalidEscape {
                token: "bad~2escape".to_owned()
            })
        );
        assert_eq!(
            unescape_token("trailing~"),
            Err(PointerError::InvalidEscape {
                token: "trailing~".to_owned()
            })
        );
        for raw in ["", "a", "a/b", "~", "~1", "x/~0/y", "POST /api/runs/{id}"] {
            assert_eq!(
                unescape_token(&escape_token(raw)).expect("roundtrip"),
                raw,
                "token {raw:?}"
            );
        }
    }

    #[test]
    fn canonical_pointer_spellings() {
        assert_eq!(
            schema_pointer("RunSummary"),
            "/components/schemas/RunSummary"
        );
        assert_eq!(
            schema_pointer("weird/name~x"),
            "/components/schemas/weird~1name~0x"
        );
        assert_eq!(
            route_pointer("POST", "/api/runs"),
            "/paths/POST ~1api~1runs"
        );
        assert_eq!(route_pointer("GET", "/"), "/paths/GET ~1");
        assert_eq!(
            append_token("/components/schemas/RunSummary", "properties"),
            "/components/schemas/RunSummary/properties"
        );
        assert_eq!(
            append_token("/components/schemas/RunSummary/properties", "a/b"),
            "/components/schemas/RunSummary/properties/a~1b"
        );
        assert_eq!(
            security_scheme_pointer("operator/Passcode~1"),
            "/components/securitySchemes/operator~1Passcode~01"
        );
        // Static fallback routes use the dedicated top-level extension
        // pointer rather than a `/*` path key.
        assert_eq!(static_fallback_pointer(), "/x-static-fallback");
        let fallback = RouteFragment {
            task_id: "route:GET /*".to_owned(),
            method: crate::core::discovery::Method::Get,
            operation_id: None,
            path: "/*".to_owned(),
            transport: Transport::StaticFallback,
            operation_citation: citation("src/server.rs", 1),
            handler_citation: citation("src/server.rs", 2),
            summary: None,
            description: None,
            security: None,
            parameters: Vec::new(),
            request_body: None,
            responses: std::collections::BTreeMap::new(),
        };
        assert_eq!(route_fragment_pointer(&fallback), "/x-static-fallback");
        assert!(is_static_fallback_route(&fallback));
        let normal = RouteFragment {
            path: "/api/runs".to_owned(),
            transport: Transport::Http,
            ..fallback.clone()
        };
        assert_eq!(route_fragment_pointer(&normal), "/paths/GET ~1api~1runs");
        // The generic route_pointer helper still accepts any method/path.
        assert_eq!(route_pointer("GET", "/*"), "/paths/GET ~1*");
    }

    #[test]
    fn static_fallback_fragment_flattens_summary_security_and_responses_at_x_extension() {
        let mut responses = BTreeMap::new();
        responses.insert(
            "200".to_owned(),
            crate::core::fragment::ResponseDraft {
                items: None,
                content_type: Some("text/html".to_owned()),
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: citation("src/server.rs", 10),
                description: None,
            },
        );
        let route = RouteFragment {
            task_id: "route:GET /*".to_owned(),
            method: crate::core::discovery::Method::Get,
            operation_id: None,
            path: "/*".to_owned(),
            transport: Transport::StaticFallback,
            operation_citation: citation("src/server.rs", 1),
            handler_citation: citation("src/server.rs", 2),
            summary: Some("Static fallback.".to_owned()),
            description: None,
            security: Some(crate::core::fragment::SecurityDraft {
                scheme: "bearer".to_owned(),
                name: "operatorPasscode".to_owned(),
                header_name: None,
                citation: citation("src/server.rs", 3),
            }),
            parameters: Vec::new(),
            request_body: None,
            responses,
        };
        let elements = flatten_fragment(&crate::core::fragment::DraftFragment::Route(Box::new(
            route,
        )));
        let pointers: Vec<&str> = elements
            .iter()
            .map(|element| element.pointer.as_str())
            .collect();
        assert_eq!(
            pointers,
            [
                "/x-static-fallback",
                "/x-static-fallback/summary",
                "/x-static-fallback/responses/200",
                "/x-static-fallback/security",
            ]
        );
        assert!(
            elements
                .iter()
                .all(|element| !element.pointer.starts_with("/paths/")),
            "{pointers:?}"
        );
    }

    #[test]
    fn pointer_id_is_stable_and_distinct_for_distinct_spellings() {
        let a = pointer_id("/components/schemas/RunSummary");
        assert_eq!(a, pointer_id("/components/schemas/RunSummary"));
        assert_ne!(a, pointer_id("/components/schemas/CreateRunRequest"));
        assert_ne!(
            pointer_id(&schema_pointer("RunSummary")),
            pointer_id(&route_pointer("POST", "/api/runs"))
        );
        // Raw and escaped spellings are different identities: callers must
        // use the canonical constructors.
        assert_ne!(
            pointer_id("/paths/POST /api/runs"),
            pointer_id("/paths/POST ~1api~1runs")
        );
    }

    #[test]
    fn registry_interning_is_idempotent_bidirectional_and_detects_collisions() {
        let mut registry = PointerRegistry::new();
        assert!(registry.is_empty());

        let run = "/components/schemas/RunSummary".to_owned();
        let route = route_pointer("POST", "/api/runs");
        let run_id = registry.intern(&run).expect("intern schema");
        assert_eq!(run_id, pointer_id(&run));
        assert_eq!(registry.intern(&run).expect("re-intern"), run_id);
        let route_id = registry.intern(&route).expect("intern route");
        assert_ne!(run_id, route_id);

        assert_eq!(registry.len(), 2);
        assert!(!registry.is_empty());
        assert_eq!(registry.id_of(&run), Some(run_id));
        assert_eq!(registry.spelling(run_id), Some(run.as_str()));
        assert_eq!(registry.id_of(&route), Some(route_id));
        assert_eq!(registry.spelling(route_id), Some(route.as_str()));
        assert_eq!(registry.id_of("/components/schemas/Other"), None);
        assert_eq!(registry.spelling(0), None);

        // Force a hash collision: claim the identity of `other` for a
        // different spelling, then try to intern `other`.
        let other = "/components/schemas/Collision".to_owned();
        let other_id = pointer_id(&other);
        registry.by_pointer.insert("spoofed".to_owned(), other_id);
        registry.by_id.insert(other_id, "spoofed".to_owned());
        assert_eq!(
            registry.intern(&other),
            Err(PointerError::Collision {
                pointer: other,
                existing: "spoofed".to_owned(),
            })
        );
        // The colliding spelling was not recorded.
        assert_eq!(registry.id_of("/components/schemas/Collision"), None);
    }

    #[test]
    fn flatten_schema_fragment_emits_canonical_pointers_in_order() {
        let mut nested_properties = BTreeMap::new();
        nested_properties.insert(
            "label".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: true,
                citation: citation("sim/src/domain.rs", 131),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
        let mut properties = BTreeMap::new();
        properties.insert(
            "nested".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::Object,
                format: None,
                schema_ref: None,
                required: false,
                citation: citation("sim/src/domain.rs", 130),
                description: Some("Nested metadata.".to_owned()),
                properties: nested_properties,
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
                citation: citation("sim/src/domain.rs", 132),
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
                    citation: citation("sim/src/domain.rs", 133),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                })),
            },
        );
        let schema = SchemaFragment {
            constraints: crate::core::fragment::Constraints::default(),
            schema_type: crate::core::fragment::SchemaType::Object,
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: citation("sim/src/domain.rs", 120),
            description: Some("Summary metadata for a simulation run.".to_owned()),
            properties,
        };

        let elements = flatten_fragment(&DraftFragment::Schema(schema.clone()));
        let pointers: Vec<&str> = elements.iter().map(|e| e.pointer.as_str()).collect();
        assert_eq!(
            pointers,
            [
                "/components/schemas/RunSummary",
                "/components/schemas/RunSummary/description",
                "/components/schemas/RunSummary/properties/nested",
                "/components/schemas/RunSummary/properties/nested/description",
                "/components/schemas/RunSummary/properties/nested/properties/label",
                "/components/schemas/RunSummary/properties/tags",
                "/components/schemas/RunSummary/properties/tags/items",
            ]
        );

        // Declaration and properties carry their citations; descriptions are
        // inferred-only and uncited.
        assert_eq!(
            elements[0].citation,
            Some(citation("sim/src/domain.rs", 120))
        );
        assert_eq!(elements[0].kind, None);
        assert_eq!(elements[1].kind, Some(ElementKind::Description));
        assert_eq!(elements[1].citation, None);
        assert_eq!(
            elements[5].citation,
            Some(citation("sim/src/domain.rs", 132))
        );
        assert_eq!(
            elements[6].citation,
            Some(citation("sim/src/domain.rs", 133))
        );
        assert!(elements.iter().all(|e| e.ref_target.is_none()));

        // Every flattened pointer interns uniquely.
        let mut registry = PointerRegistry::new();
        let ids: Vec<u64> = elements
            .iter()
            .map(|element| registry.intern(&element.pointer).expect("intern"))
            .collect();
        assert_eq!(registry.len(), elements.len());
        let mut unique = ids.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), ids.len());

        let by_pointer = flatten_schema_fragment_by_pointer(&schema);
        assert_eq!(by_pointer.len(), elements.len());
        assert!(by_pointer.contains_key("/components/schemas/RunSummary/properties/tags/items"));
    }

    #[test]
    fn flatten_schema_fragment_omits_absent_descriptions_and_properties() {
        let schema = SchemaFragment {
            constraints: crate::core::fragment::Constraints::default(),
            schema_type: crate::core::fragment::SchemaType::Object,
            task_id: "schema:Empty".to_owned(),
            name: "Empty".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: citation("sim/src/domain.rs", 1),
            description: None,
            properties: BTreeMap::new(),
        };
        let elements = flatten_schema_fragment(&schema);
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].pointer, "/components/schemas/Empty");
    }

    #[test]
    fn flatten_route_fragment_emits_canonical_pointers_kinds_and_refs() {
        use crate::core::discovery::{Method, Transport};
        use crate::core::fragment::{
            ParameterDraft, ParameterLocation, RequestBodyDraft, ResponseDraft, RouteFragment,
            SchemaType, SecurityDraft,
        };

        let mut response_properties = BTreeMap::new();
        response_properties.insert(
            "error".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: true,
                citation: citation("sim/src/server.rs", 40),
                description: Some("Failure detail.".to_owned()),
                properties: BTreeMap::new(),
                items: None,
            },
        );
        response_properties.insert(
            "tags".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::Array,
                format: None,
                schema_ref: None,
                required: false,
                citation: citation("sim/src/server.rs", 41),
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
                    citation: citation("sim/src/server.rs", 42),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                })),
            },
        );
        let mut nested_header = BTreeMap::new();
        nested_header.insert(
            "value".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: true,
                citation: citation("sim/src/server.rs", 43),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
        let mut headers = BTreeMap::new();
        headers.insert(
            "X-Rate-Limit".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::Object,
                format: None,
                schema_ref: None,
                required: false,
                citation: citation("sim/src/server.rs", 44),
                description: Some("Rate limit metadata.".to_owned()),
                properties: nested_header,
                items: None,
            },
        );
        let mut request_properties = BTreeMap::new();
        request_properties.insert(
            "seed".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::Integer,
                format: None,
                schema_ref: None,
                required: true,
                citation: citation("sim/src/server.rs", 30),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
        let mut responses = BTreeMap::new();
        responses.insert(
            "201".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: Some("RunSummary".to_owned()),
                properties: BTreeMap::new(),
                headers,
                citation: citation("sim/src/server.rs", 50),
                description: Some("Created.".to_owned()),
            },
        );
        responses.insert(
            "400".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: response_properties,
                headers: BTreeMap::new(),
                citation: citation("sim/src/server.rs", 39),
                description: None,
            },
        );
        responses.insert(
            "default".to_owned(),
            ResponseDraft {
                items: None,
                content_type: None,
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: citation("sim/src/server.rs", 60),
                description: None,
            },
        );
        let route = RouteFragment {
            task_id: "route:POST /api/runs".to_owned(),
            method: Method::Post,
            operation_id: None,
            path: "/api/runs".to_owned(),
            transport: Transport::Http,
            operation_citation: citation("sim/src/server.rs", 10),
            handler_citation: citation("sim/src/server.rs", 20),
            summary: Some("Create a run.".to_owned()),
            description: Some("Creates a simulation run.".to_owned()),
            security: Some(SecurityDraft {
                scheme: "bearer".to_owned(),
                name: "operatorPasscode".to_owned(),
                header_name: None,
                citation: citation("sim/src/server.rs", 70),
            }),
            parameters: vec![ParameterDraft {
                constraints: crate::core::fragment::Constraints::default(),
                name: "limit".to_owned(),
                location: ParameterLocation::Query,
                required: false,
                schema_type: SchemaType::Integer,
                format: None,
                pattern: None,
                citation: citation("sim/src/server.rs", 25),
                description: Some("Page size.".to_owned()),
            }],
            request_body: Some(RequestBodyDraft {
                content_type: "application/json".to_owned(),
                required: false,
                schema_ref: None,
                properties: request_properties,
                citation: citation("sim/src/server.rs", 29),
                description: Some("Run parameters.".to_owned()),
            }),
            responses,
        };

        let base = "/paths/POST ~1api~1runs";
        let elements = flatten_fragment(&DraftFragment::Route(Box::new(route.clone())));
        let pointers: Vec<&str> = elements.iter().map(|e| e.pointer.as_str()).collect();
        assert_eq!(
            pointers,
            [
                base.to_owned(),
                format!("{base}/summary"),
                format!("{base}/description"),
                format!("{base}/parameters/0"),
                format!("{base}/parameters/0/description"),
                format!("{base}/requestBody"),
                format!("{base}/requestBody/description"),
                format!("{base}/requestBody/properties/seed"),
                format!("{base}/responses/201"),
                format!("{base}/responses/201/description"),
                format!("{base}/responses/201/headers/X-Rate-Limit"),
                format!("{base}/responses/201/headers/X-Rate-Limit/description"),
                format!("{base}/responses/201/headers/X-Rate-Limit/properties/value"),
                format!("{base}/responses/400"),
                format!("{base}/responses/400/properties/error"),
                format!("{base}/responses/400/properties/error/description"),
                format!("{base}/responses/400/properties/tags"),
                format!("{base}/responses/400/properties/tags/items"),
                format!("{base}/responses/default"),
                format!("{base}/security"),
            ]
        );

        let kinds: Vec<Option<ElementKind>> = elements.iter().map(|e| e.kind).collect();
        use ElementKind::{
            Description, Header, Operation, Param, RequestField, ResponseField, Security,
            StatusCode,
        };
        assert_eq!(
            kinds,
            [
                Some(Operation),
                Some(Description),
                Some(Description),
                Some(Param),
                Some(Description),
                Some(RequestField),
                Some(Description),
                Some(RequestField),
                Some(StatusCode),
                Some(Description),
                Some(Header),
                Some(Description),
                Some(Header),
                Some(StatusCode),
                Some(ResponseField),
                Some(Description),
                Some(ResponseField),
                Some(ResponseField),
                Some(StatusCode),
                Some(Security),
            ]
        );

        // Cited structural elements carry their citations; annotations are
        // uncited inferred-only descriptions.
        assert_eq!(
            elements[0].citation,
            Some(citation("sim/src/server.rs", 10))
        );
        assert_eq!(elements[1].citation, None);
        assert_eq!(elements[2].citation, None);
        assert_eq!(
            elements[3].citation,
            Some(citation("sim/src/server.rs", 25))
        );
        assert_eq!(elements[4].citation, None);
        assert_eq!(
            elements[5].citation,
            Some(citation("sim/src/server.rs", 29))
        );
        assert_eq!(
            elements[13].citation,
            Some(citation("sim/src/server.rs", 39))
        );
        assert_eq!(
            elements[18].citation,
            Some(citation("sim/src/server.rs", 60))
        );
        assert_eq!(
            elements[19].citation,
            Some(citation("sim/src/server.rs", 70))
        );

        // `$ref` targets are canonical schema pointers on body/response only.
        let ref_targets: Vec<Option<&str>> =
            elements.iter().map(|e| e.ref_target.as_deref()).collect();
        let mut expected_refs = vec![None; elements.len()];
        expected_refs[8] = Some("/components/schemas/RunSummary");
        assert_eq!(ref_targets, expected_refs);

        // A route with no annotations or sub-elements still yields the
        // operation pointer, and `schema_ref` on the request body is recorded.
        let mut minimal = route;
        minimal.summary = None;
        minimal.description = None;
        minimal.security = None;
        minimal.parameters.clear();
        minimal.request_body = Some(RequestBodyDraft {
            content_type: "application/json".to_owned(),
            required: false,
            schema_ref: Some("CreateRunRequest".to_owned()),
            properties: BTreeMap::new(),
            citation: citation("sim/src/server.rs", 80),
            description: None,
        });
        minimal.responses = BTreeMap::from([(
            "204".to_owned(),
            ResponseDraft {
                items: None,
                content_type: None,
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: citation("sim/src/server.rs", 81),
                description: None,
            },
        )]);
        let minimal_elements = flatten_fragment(&DraftFragment::Route(Box::new(minimal)));
        assert_eq!(
            minimal_elements
                .iter()
                .map(|e| (e.pointer.as_str(), e.kind))
                .collect::<Vec<_>>(),
            [
                (base, Some(Operation)),
                (format!("{base}/requestBody").as_str(), Some(RequestField)),
                (format!("{base}/responses/204").as_str(), Some(StatusCode)),
            ]
        );
        assert_eq!(
            minimal_elements[1].ref_target.as_deref(),
            Some("/components/schemas/CreateRunRequest")
        );
        assert_eq!(minimal_elements[0].ref_target, None);
        assert_eq!(minimal_elements[2].ref_target, None);
    }

    #[test]
    fn constraint_pointers_are_told_from_elements_of_that_name() {
        for yes in [
            "/components/schemas/X/enum/0",
            "/components/schemas/X/properties/properties/minimum",
            "/components/schemas/X/properties/a/items/pattern",
            "/paths/GET ~1x/parameters/0/enum/1",
            "/paths/GET ~1x/responses/200/headers/X/maxLength",
            "/paths/GET ~1x/requestBody/properties/enum/enum/0",
        ] {
            assert!(is_constraint_pointer(yes), "{yes}");
        }
        for no in [
            "/components/schemas/minimum",
            "/components/schemas/X/properties/minimum",
            "/components/schemas/X/properties/enum",
            "/components/schemas/X/description",
            "/paths/GET ~1x",
            "/paths/GET ~1x/parameters/0",
            "/paths/GET ~1x/responses/200",
            "/x-static-fallback",
        ] {
            assert!(!is_constraint_pointer(no), "{no}");
        }
    }
}
