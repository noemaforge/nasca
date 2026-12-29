use super::*;
use std::fmt;

use crate::core::citation::{DropReason, SourceKind};
use crate::core::evidence::{ElementKind, Evidence};
use crate::core::fragment::{
    Constraint, ParameterLocation, description_allowed, is_valid_route_path,
};
use crate::core::lexical::Family;
use crate::core::param_source::HeaderUse;
use crate::io::store::DropRecord;

/// Anti-gaming span cap (blueprint §5 rule 2): `end_line - start_line` must
/// not exceed this value. A citation may therefore cover at most
/// `MAX_SPAN_LINE_DIFF + 1` = 16 consecutive lines, so a model cannot cite an
/// entire 300-line handler to smuggle a substring match.
pub const MAX_SPAN_LINE_DIFF: u32 = 15;

/// Rule-5 anchor predicate, owned by the element-aware anchor layer (T3.3).
///
/// Receives the comment-stripped text of the cited span (normalized lines
/// joined with `\n`) and reports whether the expected element anchor matches.
pub type AnchorPredicate<'a> = &'a dyn Fn(&str) -> bool;

/// Source-language context for rule-5 string-literal scanning.
///
/// [`CitationReader`] selects this from the cited file extension
/// ([`anchor_language`]): Rust, JS/TS, Go and Python files use their own
/// lexical rules, and every other file uses the comment and quote rules of its
/// language family ([`crate::core::lexical`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AnchorLanguage {
    /// Rust: double-quoted and raw strings (`r"..."`, `r#"..."#`) and char
    /// literals (`'x'`, `'\n'`, `'\u{..}'`) are string spans; lifetimes
    /// (`'a`, `&'a str`, `<'a>`) are never string spans.
    #[default]
    Rust,
    /// Python: single-, double- and triple-quoted strings with backslash
    /// escapes are string spans, including content containing `;` or `"`.
    Python,
    /// JavaScript / TypeScript: single- and double-quoted strings,
    /// template literals (with nested `${...}` expressions treated as one
    /// opaque span), and recognizable regex literals are masked as string
    /// spans. Both `//` line comments and `/* ... */` block comments are
    /// stripped before anchor checks. Operation anchors match Express route
    /// declarations (`.get('/x', h)`, `.route('/x').post(h)`).
    JavaScript,
    /// Go: interpreted strings (`"..."`), raw strings (`` `...` ``, which may
    /// span lines), and rune literals (`'x'`) are string spans. Both `//`
    /// line comments and `/* ... */` block comments are stripped before
    /// anchor checks. Operation anchors match net/http and chi route
    /// registrations (`mux.HandleFunc("GET /x", h)`, `r.Get("/x", h)`).
    Go,
    /// Any other file, with the comment and quote rules of its family. An
    /// ordinary quoted string never continues past the end of its line.
    Other(Family),
}

/// Language-aware anchor predicate used by [`CitationReader::check`] and
/// [`CitationReader::verify_citation_without_snippet`].
///
/// Receives the comment-stripped span text and the source-language context
/// selected from the cited file extension.
pub type LanguageAnchorPredicate<'a> = &'a dyn Fn(&str, AnchorLanguage) -> bool;

/// Framework-supplied rule-5 anchor tables.
///
/// Adapters own the framework spellings; this module stays pure std and
/// framework-agnostic. T3.5 plugs a [`crate::adapters::FrameworkAdapter`] in
/// by passing its two methods as a local closure/static table:
///
/// ```ignore
/// let rules = AnchorRules::new(
///     |code| adapter.status_symbols(code),
///     adapter.implicit_ok_markers(),
/// );
/// ```
///
/// - `status_symbols(code)` returns the framework symbol spellings accepted
///   for HTTP status `code` (e.g. `StatusCode::NOT_FOUND`,
///   `HTTPStatus.NOT_FOUND`). Only consulted for the cited code.
/// - `implicit_ok_markers` returns return-expression markers that justify an
///   implicit `200 OK` citation (e.g. `Json(`, `self.json(`,
///   `IntoResponse`). Never consulted for non-200 status codes.
pub struct AnchorRules<'a> {
    status_symbols: Box<dyn Fn(u16) -> &'a [&'static str] + 'a>,
    implicit_ok_markers: &'a [&'static str],
}

impl<'a> AnchorRules<'a> {
    /// Build rules from framework-supplied status symbols and implicit-200
    /// markers.
    ///
    /// The status-symbol function is boxed so an owning rule table (for
    /// example [`crate::adapters::CombinedAnchorRules`]) can lend slices it
    /// owns for the lifetime of the rules value.
    pub fn new<F>(status_symbols: F, implicit_ok_markers: &'a [&'static str]) -> Self
    where
        F: Fn(u16) -> &'a [&'static str] + 'a,
    {
        Self {
            status_symbols: Box::new(status_symbols),
            implicit_ok_markers,
        }
    }

    /// Rules with no status symbols and no implicit-200 markers.
    #[must_use]
    pub fn empty() -> AnchorRules<'static> {
        fn no_symbols(_: u16) -> &'static [&'static str] {
            &[]
        }
        AnchorRules::new(no_symbols, &[])
    }

    /// The status symbol spellings declared for `code`.
    #[must_use]
    pub fn status_symbols(&self, code: u16) -> &[&'static str] {
        (self.status_symbols)(code)
    }

    /// The adapter-declared implicit-200 return-expression markers.
    #[must_use]
    pub fn implicit_ok_markers(&self) -> &[&str] {
        self.implicit_ok_markers
    }

    /// Whether `text` (already comment-stripped by rule 4) satisfies the
    /// element anchor for `kind` and `target`, scanning strings as Rust.
    ///
    /// A `kind`/`target` pair that does not agree fails closed (`false`).
    /// Prefer [`Self::matches_in`] when the cited file language is known.
    #[must_use]
    pub fn matches(&self, kind: ElementKind, target: &AnchorTarget, text: &str) -> bool {
        self.matches_in(kind, target, text, AnchorLanguage::Rust)
    }

    /// Whether `text` (already comment-stripped by rule 4) satisfies the
    /// element anchor for `kind` and `target` under `language` string-scanning
    /// rules.
    ///
    /// A `kind`/`target` pair that does not agree fails closed (`false`).
    #[must_use]
    pub fn matches_in(
        &self,
        kind: ElementKind,
        target: &AnchorTarget,
        text: &str,
        language: AnchorLanguage,
    ) -> bool {
        match (kind, target) {
            (ElementKind::Operation, AnchorTarget::Operation { method, path }) => {
                operation_anchor_matches_in(text, method, path, language)
            }
            (ElementKind::Param, AnchorTarget::Identifier(name)) => {
                identifier_anchor_matches_in(text, name, language)
                    || (language == AnchorLanguage::Rust
                        && contains_rust_key_value_lookup(text, name))
            }
            (ElementKind::Param, AnchorTarget::Parameter { name, location }) => {
                let identifier = self.matches_in(
                    kind,
                    &AnchorTarget::Identifier(name.clone()),
                    text,
                    language,
                );
                parameter_anchor_matches_in(text, name, *location, identifier, language)
            }
            (
                ElementKind::RequestField | ElementKind::ResponseField,
                AnchorTarget::Identifier(name),
            ) => identifier_anchor_matches_in(text, name, language),
            (ElementKind::Header, AnchorTarget::Identifier(name)) => {
                let identifier = identifier_anchor_matches_in(text, name, language);
                header_anchor_matches_in(text, name, HeaderUse::Set, identifier, language)
            }
            (
                ElementKind::Param
                | ElementKind::RequestField
                | ElementKind::ResponseField
                | ElementKind::Header,
                AnchorTarget::Constraint { constraint, names },
            ) => constraint_anchor_matches_in(text, constraint, names, language),
            (ElementKind::StatusCode, AnchorTarget::StatusCode(code)) => {
                status_code_anchor_matches_in(text, *code, self, language)
            }
            // The entries of a list response, which have no name. A status that
            // does not exist stands for a target that nothing matches.
            (ElementKind::ResponseField, AnchorTarget::StatusCode(code)) => {
                (100..=599).contains(code)
                    && status_code_anchor_matches_in(text, *code, self, language)
            }
            (ElementKind::Security, AnchorTarget::Security) => {
                security_anchor_matches_in(text, language)
            }
            (ElementKind::Security, AnchorTarget::ApiKey(header)) => {
                let guard = security_anchor_matches_in(text, language);
                header_anchor_matches_in(text, header, HeaderUse::Read, guard, language)
            }
            (ElementKind::Security, AnchorTarget::ApiKeyCookie(cookie)) => {
                let guard = security_anchor_matches_in(text, language);
                cookie_anchor_matches_in(text, cookie, guard, language)
            }
            (ElementKind::Description, AnchorTarget::Description { parent_verified }) => {
                description_allowed(*parent_verified)
            }
            (ElementKind::ResponseField, AnchorTarget::SseEvent(event_name)) => {
                sse_event_anchor_matches_with(text, event_name, language, None)
            }
            (ElementKind::ResponseField, AnchorTarget::SseHeartbeat(comment)) => {
                sse_heartbeat_anchor_matches_in(text, comment, language)
            }
            (ElementKind::Header, AnchorTarget::SseReconnect) => {
                sse_reconnect_anchor_matches_in(text, language)
            }
            _ => false,
        }
    }
}

impl fmt::Debug for AnchorRules<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnchorRules")
            .field("implicit_ok_markers", &self.implicit_ok_markers)
            .finish_non_exhaustive()
    }
}

/// The element-specific anchor target checked by rule 5.
///
/// Each structural [`ElementKind`] maps to one target shape; a mismatched
/// kind/target pair fails closed in [`AnchorRules::matches`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnchorTarget {
    /// Router declaration or canonical route: path string plus method token.
    Operation {
        /// HTTP method (matched case-insensitively as a token).
        method: String,
        /// Canonical route path (matched as a path token, not a prefix).
        path: String,
    },
    /// Field / parameter / header / `$ref` identifier, also accepting
    /// serialization renames and quoted dict keys.
    ///
    /// `$ref` targets (e.g. `request_body.schema_ref` or
    /// `responses.*.schema_ref`) use this variant under
    /// [`ElementKind::RequestField`] or [`ElementKind::ResponseField`] with the
    /// referenced schema name (for example `RunSummary`), anchored by the same
    /// identifier-boundary and serialization-rename rules.
    Identifier(String),
    /// Request parameter whose location is known, anchored by the key that the
    /// code reads rather than by the variable that holds it
    /// ([`crate::core::param_key`]).
    Parameter {
        /// The name on the wire.
        name: String,
        /// Where it is sent.
        location: ParameterLocation,
    },
    /// An allowed value, a bound or a pattern ([`crate::core::constraint`]).
    Constraint {
        /// What the span has to show.
        constraint: Constraint,
        /// The names of the constrained element on the wire and in the code.
        names: Vec<String>,
    },
    /// HTTP status code: explicit literal, adapter symbol, or (for 200 only)
    /// an adapter implicit-OK marker.
    StatusCode(u16),
    /// Auth guard, middleware call, or `requires_auth` declaration.
    Security,
    /// [`Self::Security`] for an API key sent in this header, also anchored by
    /// a call that reads the header ([`crate::core::param_key::key_anchors`]).
    ApiKey(String),
    /// [`Self::Security`] for an API key sent in this cookie, also anchored by
    /// a call that reads the cookie ([`crate::core::param_source::cookie_anchors`]).
    ApiKeyCookie(String),
    /// Description annotation, permitted only under a verified parent.
    Description {
        /// Whether the parent element passed verification.
        parent_verified: bool,
    },
    /// SSE event-name emission (`event: <name>`, format calls with const
    /// bindings, or SSE event struct/helper constructors).
    SseEvent(String),
    /// SSE heartbeat comment frame literal (e.g. `": ping"`, `": keepalive"`).
    SseHeartbeat(String),
    /// SSE `Last-Event-ID` reconnect header read.
    SseReconnect,
}

impl AnchorTarget {
    /// Construct an [`AnchorTarget::Operation`].
    #[must_use]
    pub fn operation(method: impl Into<String>, path: impl Into<String>) -> Self {
        Self::Operation {
            method: method.into(),
            path: path.into(),
        }
    }

    /// Construct an [`AnchorTarget::Identifier`].
    #[must_use]
    pub fn identifier(name: impl Into<String>) -> Self {
        Self::Identifier(name.into())
    }

    /// Construct an [`AnchorTarget::Parameter`].
    #[must_use]
    pub fn parameter(name: impl Into<String>, location: ParameterLocation) -> Self {
        Self::Parameter {
            name: name.into(),
            location,
        }
    }

    /// Construct an [`AnchorTarget::StatusCode`].
    #[must_use]
    pub const fn status_code(code: u16) -> Self {
        Self::StatusCode(code)
    }

    /// Construct an [`AnchorTarget::Security`].
    #[must_use]
    pub const fn security() -> Self {
        Self::Security
    }

    /// Construct an [`AnchorTarget::ApiKey`].
    #[must_use]
    pub fn api_key(header: impl Into<String>) -> Self {
        Self::ApiKey(header.into())
    }

    /// Construct an [`AnchorTarget::ApiKeyCookie`].
    #[must_use]
    pub fn api_key_cookie(cookie: impl Into<String>) -> Self {
        Self::ApiKeyCookie(cookie.into())
    }

    /// Construct an [`AnchorTarget::Description`] gated on parent verification.
    #[must_use]
    pub const fn description(parent_verified: bool) -> Self {
        Self::Description { parent_verified }
    }

    /// Construct an [`AnchorTarget::SseEvent`].
    #[must_use]
    pub fn sse_event(name: impl Into<String>) -> Self {
        Self::SseEvent(name.into())
    }

    /// Construct an [`AnchorTarget::SseHeartbeat`].
    #[must_use]
    pub fn sse_heartbeat(comment: impl Into<String>) -> Self {
        Self::SseHeartbeat(comment.into())
    }

    /// Construct an [`AnchorTarget::SseReconnect`].
    #[must_use]
    pub const fn sse_reconnect() -> Self {
        Self::SseReconnect
    }

    /// Build a target from an [`ElementKind`] and its string form.
    ///
    /// - `Operation`: `"METHOD /path"` where `METHOD` is alphabetic (matched
    ///   case-insensitively) and the path starts with `/`.
    /// - `Param` / `RequestField` / `ResponseField` / `Header`: an identifier
    ///   made of alphanumeric characters plus `_`/`-` (hyphens allowed for
    ///   header names), with at least one alphanumeric character.
    /// - `StatusCode`: a decimal HTTP status code.
    /// - `Security`: any string (the anchor is token-based).
    /// - `Description`: any string; `parent_verified` carries the gate.
    ///
    /// Returns `None` when the string is empty or malformed for the kind.
    #[must_use]
    pub fn parse_for_kind(kind: ElementKind, target: &str, parent_verified: bool) -> Option<Self> {
        match kind {
            ElementKind::Operation => {
                if target.chars().any(char::is_control) {
                    return None;
                }
                let mut parts = target.split_whitespace();
                let method = parts.next()?;
                let path = parts.next()?;
                if parts.next().is_some() {
                    return None;
                }
                if !is_valid_http_method(method) || !is_valid_route_path(path) {
                    return None;
                }
                Some(Self::operation(method, path))
            }
            ElementKind::Param
            | ElementKind::RequestField
            | ElementKind::ResponseField
            | ElementKind::Header => {
                if is_valid_identifier_target(target) {
                    Some(Self::identifier(target))
                } else {
                    None
                }
            }
            ElementKind::StatusCode => {
                if target.is_empty() || !target.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                target.parse::<u16>().ok().map(Self::status_code)
            }
            ElementKind::Security => Some(Self::security()),
            ElementKind::Description => Some(Self::description(parent_verified)),
        }
    }
}

/// A valid HTTP method token for [`AnchorTarget::parse_for_kind`]: non-empty
/// ASCII alphabetic (e.g. `GET`, `POST`, `DELETE`; matched case-insensitively).
pub(super) fn is_valid_http_method(method: &str) -> bool {
    !method.is_empty() && method.bytes().all(|byte| byte.is_ascii_alphabetic())
}

/// A valid identifier target: at least one alphanumeric character, with only
/// alphanumeric, `_`, or `-` (header hyphens) characters. Whitespace, control
/// characters and punctuation-only strings are rejected.
pub(super) fn is_valid_identifier_target(target: &str) -> bool {
    if target.is_empty() {
        return false;
    }
    let mut has_alphanumeric = false;
    for ch in target.chars() {
        if ch.is_alphanumeric() {
            has_alphanumeric = true;
        } else if ch != '_' && ch != '-' {
            return false;
        }
    }
    has_alphanumeric
}

/// One element submitted to the citation gate for anchor verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementRequest {
    /// Owning task id, carried into drop records.
    pub task_id: String,
    /// Element kind (operation, field, status code, security, ...).
    pub kind: ElementKind,
    /// JSON Pointer / logical pointer of the element in the draft.
    pub pointer: String,
    /// Draft provenance (deterministic static vs LLM draft).
    pub source_kind: SourceKind,
    /// The cited source span, or `None` for an uncited description
    /// annotation (the only element kind that may be uncited, and only under
    /// a verified parent).
    pub citation: Option<Citation>,
    /// What the span must anchor for this element kind.
    pub target: AnchorTarget,
}

impl ElementRequest {
    /// Construct a cited element verification request.
    pub fn new(
        task_id: impl Into<String>,
        kind: ElementKind,
        pointer: impl Into<String>,
        source_kind: SourceKind,
        citation: Citation,
        target: AnchorTarget,
    ) -> Self {
        Self {
            task_id: task_id.into(),
            kind,
            pointer: pointer.into(),
            source_kind,
            citation: Some(citation),
            target,
        }
    }

    /// Construct an uncited element verification request.
    ///
    /// Only `Description` elements may be uncited; any other kind with
    /// `citation == None` fails closed with [`DropReason::FileMissing`].
    pub fn new_uncited(
        task_id: impl Into<String>,
        kind: ElementKind,
        pointer: impl Into<String>,
        source_kind: SourceKind,
        target: AnchorTarget,
    ) -> Self {
        Self {
            task_id: task_id.into(),
            kind,
            pointer: pointer.into(),
            source_kind,
            citation: None,
            target,
        }
    }

    /// Construct an uncited `Description` request gated on its parent element.
    pub fn description(
        task_id: impl Into<String>,
        pointer: impl Into<String>,
        parent_verified: bool,
    ) -> Self {
        Self::new_uncited(
            task_id,
            ElementKind::Description,
            pointer,
            SourceKind::LlmDraft,
            AnchorTarget::description(parent_verified),
        )
    }
}

/// An element that passed the citation gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedElement {
    /// Owning task id.
    pub task_id: String,
    /// Element kind.
    pub element_kind: ElementKind,
    /// JSON Pointer / logical pointer of the element.
    pub pointer: String,
    /// The verified citation, if the element was cited.
    pub citation: Option<Citation>,
    /// Evidence grade assigned by the core gate.
    pub evidence: Evidence,
    /// Full check details (all facts true for an LLM draft).
    pub check: CitationCheck,
}

/// A dropped element with everything App/T4.3 needs to append a `drops` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DroppedElement {
    /// Owning task id.
    pub task_id: String,
    /// Element kind.
    pub element_kind: ElementKind,
    /// JSON Pointer / logical pointer of the element.
    pub pointer: String,
    /// Exact core [`DropReason`] from `core::citation::verify_element`.
    pub drop_reason: DropReason,
    /// The rejected citation, if the element was cited.
    pub citation: Option<Citation>,
    /// Full check details including the concrete [`CitationFailure`].
    pub check: CitationCheck,
}

impl DroppedElement {
    /// Convert into an append-only [`DropRecord`] for `io::store`'s `drops`
    /// table, encoding the citation (or `null` when uncited) as JSON and the
    /// kind/reason with their stable model spellings.
    #[must_use]
    pub fn into_drop_record(self, created_at: impl Into<String>) -> DropRecord {
        let citation_json = match &self.citation {
            Some(citation) => citation_to_json_string(citation),
            None => "null".to_owned(),
        };
        DropRecord::new(
            self.task_id,
            self.element_kind.as_str(),
            self.pointer,
            self.drop_reason.as_str(),
            citation_json,
            created_at,
        )
    }
}

/// Serialize one [`Citation`] to a compact JSON object using only `std`.
///
/// The output matches the blueprint's `citation` shape:
/// `{"file":"...","start_line":N,"end_line":N,"snippet":"..."}` with `"`,
/// `\`, and control characters escaped.
#[must_use]
pub fn citation_to_json_string(citation: &Citation) -> String {
    let mut out = String::new();
    out.push_str("{\"file\":");
    push_json_string(&mut out, &citation.file);
    out.push_str(",\"start_line\":");
    out.push_str(&citation.start_line.to_string());
    out.push_str(",\"end_line\":");
    out.push_str(&citation.end_line.to_string());
    out.push_str(",\"snippet\":");
    push_json_string(&mut out, &citation.snippet);
    out.push('}');
    out
}

pub(super) fn push_json_string(out: &mut String, value: &str) {
    use std::fmt::Write as _;

    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            ch if u32::from(ch) < 0x20 => {
                write!(out, "\\u{:04x}", u32::from(ch)).expect("writing to String cannot fail");
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
}

/// Outcome of verifying one element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElementResult {
    /// The element passed and is kept with its evidence grade.
    Kept(VerifiedElement),
    /// The element failed and must be logged to `drops`.
    Dropped(DroppedElement),
}

impl ElementResult {
    /// Whether the element was kept.
    #[must_use]
    pub const fn is_kept(&self) -> bool {
        matches!(self, Self::Kept(_))
    }

    /// The drop record when the element was dropped.
    #[must_use]
    pub const fn drop_record(&self) -> Option<&DroppedElement> {
        match self {
            Self::Kept(_) => None,
            Self::Dropped(dropped) => Some(dropped),
        }
    }
}

/// Kept and dropped elements of a verified batch.
///
/// Invariant: `kept.len() + dropped.len() == batch.len()` (accounting
/// conservation from the core gate).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ElementBatchResult {
    /// Elements that passed the gate.
    pub kept: Vec<VerifiedElement>,
    /// Elements dropped with their exact reason and citation.
    pub dropped: Vec<DroppedElement>,
}
