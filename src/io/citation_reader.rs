//! Repo-confined snippet reading and deterministic citation gate (rules 1–4).
//!
//! # Layer boundary
//!
//! This module owns every filesystem decision of the citation gate — repo
//! confinement, line-range validity, the anti-gaming span cap, snippet
//! normalization and comment stripping — and reduces them to the pure
//! booleans of [`CitationFacts`] so the Lean-mirrored decision functions in
//! `src/core/citation.rs` stay 100% pure and replayable against the formal
//! oracle.
//!
//! Rule 5 (element-aware anchor checks) lives in this module's anchor layer:
//! [`AnchorRules`] carries framework-supplied status symbols and implicit-200
//! markers, [`AnchorTarget`] describes what one element kind must prove, and
//! [`AnchorRules::matches`] evaluates that target over the comment-stripped
//! text of the cited span. [`CitationReader::verify_citation`] accepts an
//! [`AnchorPredicate`] evaluated over that text, so identifiers mentioned only
//! in `//` or `#` comments never pass as code evidence, and
//! [`CitationReader::verify_element_citation`] / [`CitationReader::verify_element_batch`]
//! bind the predicate to [`ElementKind`] and produce drop records with the
//! exact [`DropReason`] from `core::citation`.
//!
//! # Snippet normalization contract (rule 3)
//!
//! Both the cited file and the submitted snippet are reduced to the same
//! normalized line form before comparison:
//!
//! - Content is split on `\n`. A single final line ending (LF or CRLF) does
//!   not create an extra empty line, so a snippet with or without a trailing
//!   newline matches the same span.
//! - Each line is trimmed of trailing ASCII whitespace (spaces, tabs and the
//!   `\r` of CRLF).
//! - The span `[start_line..=end_line]` matches when its normalized lines are
//!   identical, line for line, to the snippet's normalized lines.
//! - Empty content has zero lines: an empty file has no citable lines and an
//!   empty snippet never matches any span.
//!
//! # Comment stripping contract (rule 4)
//!
//! See [`strip_comments`] for the minimal fail-closed algorithm: each line is
//! cut at the earliest `//` or `#`, with the single exception of a balanced
//! line-leading Rust `serde` attribute in `.rs` files (so
//! `#[serde(rename = "...")]` stays anchor evidence). Over-stripping code or
//! string literals is deliberate; comment text never survives as code
//! evidence.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::core::citation::{CitationFacts, DropReason, SourceKind, VerifyResult, verify_element};
use crate::core::dependency::Dependency;
use crate::core::evidence::{ElementKind, Evidence};
use crate::core::fragment::{
    Constraint, ParameterLocation, description_allowed, is_valid_route_path,
};
use crate::core::lexical::{self, Family};
use crate::core::param_source::{self, HeaderUse, Syntax};
use crate::core::path_template::normalize_path_template;
use crate::core::route_anchor::{self, LiteralSpan};
use crate::core::value_source::{self, Language};
use crate::io::go_lex::{go_string_literal_at, lex_go, skip_go_literal_at};
use crate::io::js_lex::JsLexTracker;
use crate::io::store::DropRecord;

/// One code citation as submitted by an agent (blueprint §5 `DraftFragment`).
///
/// Re-exported from [`crate::core::fragment::Citation`] so the fragment
/// contract, adapters, the citation gate, and task payloads share one
/// serde-enabled type.
pub use crate::core::fragment::Citation;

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
            (ElementKind::Description, AnchorTarget::Description { parent_verified }) => {
                description_allowed(*parent_verified)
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
    /// Description annotation, permitted only under a verified parent.
    Description {
        /// Whether the parent element passed verification.
        parent_verified: bool,
    },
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

    /// Construct an [`AnchorTarget::Description`] gated on parent verification.
    #[must_use]
    pub const fn description(parent_verified: bool) -> Self {
        Self::Description { parent_verified }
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
fn is_valid_http_method(method: &str) -> bool {
    !method.is_empty() && method.bytes().all(|byte| byte.is_ascii_alphabetic())
}

/// A valid identifier target: at least one alphanumeric character, with only
/// alphanumeric, `_`, or `-` (header hyphens) characters. Whitespace, control
/// characters and punctuation-only strings are rejected.
fn is_valid_identifier_target(target: &str) -> bool {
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

fn push_json_string(out: &mut String, value: &str) {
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

/// Rule-5 anchor for [`ElementKind::Operation`]: the span must contain the
/// canonical route path (as the declaration's route-path argument, not an
/// arbitrary string in a handler body) and the HTTP method call syntax
/// (case-insensitive) **within the same route declaration or class block**.
///
/// Scoping rules:
///
/// - When the span contains `.route(...)` declarations, each balanced
///   declaration is checked independently so a path from one route can never
///   combine with a method from another route or from unrelated code. The path
///   is the declaration's first argument: for Rust a string literal, a
///   constant path, or `concat!(...)`; constants declared in the span are
///   resolved exactly and others are opaque operands consistent with the
///   visible literal chunks (see [`route_declaration_path_matches`]). For
///   other languages it is the first string-literal argument (including Rust
///   raw strings). Method calls must be top-level method expressions (paren
///   depth 1 inside `.route(...)`, including chained `.post(`), never calls
///   inside handler closures/bodies. `.route` inside string literals is
///   ignored and malformed declarations with an unterminated `(` are
///   discarded (fail closed).
/// - Otherwise, when the span contains Python `class ...:` blocks, each
///   indentation-scoped class block is checked independently so a path from
///   one `HomeAssistantView` class cannot combine with a method from another.
///   The path is the string assigned to `url =` (plus `extra_urls` entries),
///   never a string in a handler body, and the method must be a handler
///   definition (`def get(` / `async def post(`), not an arbitrary call.
/// - Otherwise the span is split into contiguous indentation blocks and the
///   path and handler definition must share one block. If the span still
///   contains multiple route-path assignments (multiple `url =` declarations
///   or multiple assigned slash-prefixed path literals) without a class
///   header, the fallback fails closed (no anchor).
/// - In Rust, a balanced `.fallback(...)` or `.fallback_service(...)`
///   declaration anchors only the canonical `GET /*` static-fallback
///   operation; any other method or path still requires the normal route or
///   handler rules.
///
/// Example: `.route("/api/runs", get(get_runs).post(post_run))` anchors on
/// path `/api/runs` plus method call syntax `get(` or `.post(`.
#[must_use]
pub fn operation_anchor_matches(text: &str, method: &str, path: &str) -> bool {
    operation_anchor_matches_in(text, method, path, AnchorLanguage::Rust)
}

/// Operation anchor for an emitted OpenAPI path template.
///
/// The assembled document stores the normalized template (`/users/{id}`)
/// while the cited route declaration keeps the framework spelling
/// (`/users/:id`, `/users/<id>`, ...) and, for a mounted router, only the
/// suffix it declares (`/:id`). This matches the exact template first (via
/// [`operation_anchor_matches_in`]), then tries every string literal in the
/// span whose normalized form
/// ([`normalize_path_template`](crate::core::path_template::normalize_path_template))
/// equals `template` or is a non-root suffix of it. The method scoping rules
/// of the exact match still apply to every candidate literal, so a path from
/// one declaration can never combine with a method from another.
#[must_use]
pub fn operation_anchor_matches_template(
    text: &str,
    method: &str,
    template: &str,
    language: AnchorLanguage,
) -> bool {
    if operation_anchor_matches_in(text, method, template, language) {
        return true;
    }
    let mut seen = BTreeSet::new();
    for span in find_string_spans(text, language) {
        let Some(literal) = text.get(span.content_start..span.content_end) else {
            continue;
        };
        if !seen.insert(literal) {
            continue;
        }
        let normalized = normalize_path_template(literal).path;
        // A mounted router declares `/:id` (or `/`) while the assembled
        // document spells the full `/products/{id}` path, so a non-root
        // normalized suffix also anchors the operation.
        let path_matches = normalized == template
            || (normalized.starts_with('/')
                && normalized != "/"
                && template.ends_with(&normalized));
        if path_matches && operation_anchor_matches_in(text, method, literal, language) {
            return true;
        }
    }
    false
}

/// Language-aware [`operation_anchor_matches`] using `language` string-scanning
/// rules.
#[must_use]
pub fn operation_anchor_matches_in(
    text: &str,
    method: &str,
    path: &str,
    language: AnchorLanguage,
) -> bool {
    if language == AnchorLanguage::JavaScript {
        return express_operation_anchor_matches(text, method, path);
    }
    if language == AnchorLanguage::Go {
        return go_operation_anchor_matches(text, method, path);
    }
    if language == AnchorLanguage::Rust
        && path == "/*"
        && method.eq_ignore_ascii_case("GET")
        && rust_fallback_declaration_present(text)
    {
        return true;
    }
    if let AnchorLanguage::Other(_) = language {
        return declared_route_matches(text, method, path, language);
    }
    if language == AnchorLanguage::Python
        && (fastapi_operation_anchor_matches(text, method, path)
            || declared_route_matches(text, method, path, language))
    {
        return true;
    }
    let declarations = route_declaration_slices(text, language);
    if !declarations.is_empty() {
        // Rust route paths may be constants; resolve the ones declared in the
        // span once for all declarations.
        let rust_consts = (language == AnchorLanguage::Rust).then(|| rust_visible_consts(text));
        return declarations.iter().any(|declaration| {
            route_declaration_path_matches(declaration, path, language, rust_consts.as_ref())
                && route_declaration_method_matches(declaration, method, language)
        });
    }
    let classes = class_block_slices(text);
    if !classes.is_empty() {
        if language == AnchorLanguage::Python {
            let empty = PythonConstMap::new();
            return classes.iter().any(|block| {
                python_class_body_routes(block, &empty, false).is_some_and(|routes| {
                    routes.paths.iter().any(|candidate| candidate == path)
                        && routes
                            .handler_names
                            .iter()
                            .any(|name| name.eq_ignore_ascii_case(method))
                })
            });
        }
        return classes.iter().any(|block| {
            block_route_paths(block, language)
                .iter()
                .any(|candidate| candidate == path)
                && handler_definition_matches(block, method, language)
        });
    }
    fallback_operation_matches(text, method, path, language)
}

/// Whether one declaration names both `path` and `method`
/// ([`route_anchor`]). Python accepts only `methods=[...]` arguments, as Flask
/// writes them: its other shapes have their own rules.
fn declared_route_matches(text: &str, method: &str, path: &str, language: AnchorLanguage) -> bool {
    let Some(method) = route_anchor::method_id(method) else {
        return false;
    };
    let labelled_only = language == AnchorLanguage::Python;
    let method_labels: &[&str] = if labelled_only {
        &["methods"]
    } else {
        &["method", "methods", "via"]
    };
    let literals: Vec<LiteralSpan> = find_string_spans(text, language)
        .iter()
        .map(|span| literal_span(text, *span))
        .collect();
    // Elsewhere `@name` is a variable (Ruby, Perl) or an attribute read (Elixir).
    let annotations = matches!(
        language,
        AnchorLanguage::Python
            | AnchorLanguage::Other(
                Family::CLike | Family::CNested | Family::CQuoted | Family::Dart | Family::Blood
            )
    );
    let tokens = route_anchor::tokenize(text, &literals, path, method_labels, annotations);
    route_anchor::anchor_matches(labelled_only, method, 1, &tokens)
}

/// The literal around some string content, with its one or three quotes. The
/// content of a JavaScript regex, whose quote is 0, includes its end.
fn literal_span(text: &str, span: StringSpan) -> LiteralSpan {
    let StringSpan {
        content_start,
        content_end,
        quote,
    } = span;
    let bytes = text.as_bytes();
    let opening = bytes[content_start - 1];
    let quotes = if content_start >= 3 && bytes[content_start - 3..content_start] == [opening; 3] {
        3
    } else {
        1
    };
    let mut end = if quote == 0 {
        content_end
    } else {
        (content_end + quotes).min(text.len())
    };
    // An unterminated literal has no closing quotes to step over.
    while !text.is_char_boundary(end) {
        end += 1;
    }
    LiteralSpan {
        start: content_start - quotes,
        content_start,
        content_end,
        end,
    }
}

/// Whether `text` contains a balanced Rust `.fallback(...)` or
/// `.fallback_service(...)` declaration outside string literals and block
/// comments.
fn rust_fallback_declaration_present(text: &str) -> bool {
    let spans = find_string_spans(text, AnchorLanguage::Rust);
    let bytes = text.as_bytes();
    let mut search = 0usize;
    while search < text.len() {
        // Skip block comments: the citation gate strips line comments only,
        // so a commented-out declaration must not anchor.
        let block = text[search..].find("/*").map(|rel| search + rel);
        let fallback = text[search..].find(".fallback").map(|rel| search + rel);
        let start = match (block, fallback) {
            (Some(open), Some(call)) if open < call => match text[open + 2..].find("*/") {
                Some(close) => {
                    search = open + 2 + close + 2;
                    continue;
                }
                None => break,
            },
            (_, Some(call)) => call,
            _ => break,
        };
        let token_end = start + ".fallback".len();
        if occurrence_in_string(&spans, start, token_end) {
            search = next_char_boundary(text, start);
            continue;
        }
        let mut open = token_end;
        if text[open..].starts_with("_service") {
            open += "_service".len();
        }
        while open < bytes.len() && bytes[open].is_ascii_whitespace() {
            open += 1;
        }
        if bytes.get(open) == Some(&b'(')
            && matching_paren(text, open, AnchorLanguage::Rust).is_some()
        {
            return true;
        }
        search = next_char_boundary(text, start);
    }
    false
}

/// Extract the first string-literal argument of a `.route(...)` declaration
/// slice (the route path argument, including Rust raw strings).
fn route_declaration_path(declaration: &str, language: AnchorLanguage) -> Option<&str> {
    let bytes = declaration.as_bytes();
    let open = declaration.find('(')?;
    let mut i = open + 1;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    string_literal_at(declaration, i, language).map(|(content, _)| content)
}

/// Whether the path argument of a `.route(...)` declaration matches `path`.
///
/// Rust registrations may spell the path as a constant (`MCP_PATH`), a
/// qualified constant (`crate::api::MCP_PATH`), a parenthesized expression or
/// `concat!(...)`. A constant whose declaration is visible in the span
/// (`rust_consts`, collected from the whole span) is resolved to its string
/// value and compared exactly; a constant that is not visible is an opaque
/// operand that only has to be consistent with the literal chunks around it
/// (the same rule the Go anchor applies). Call operands and other
/// non-constant expressions fail closed.
fn route_declaration_path_matches(
    declaration: &str,
    path: &str,
    language: AnchorLanguage,
    rust_consts: Option<&HashMap<String, String>>,
) -> bool {
    if language != AnchorLanguage::Rust {
        return route_declaration_path(declaration, language) == Some(path);
    }
    let Some(open) = declaration.find('(') else {
        return false;
    };
    let Some(close) = matching_paren(declaration, open, language) else {
        return false;
    };
    let start = open + 1;
    let end = first_top_level_comma(declaration, start, close, language).unwrap_or(close);
    let empty = HashMap::new();
    let consts = rust_consts.unwrap_or(&empty);
    let mut parts = Vec::new();
    rust_path_parts(declaration, start, end, consts, &mut parts)
        && rust_path_parts_match(&parts, path)
}

/// One operand of a Rust route path expression.
enum RustPathPart {
    /// A string value visible in the span (a literal or a resolved constant).
    Literal(String),
    /// A constant path whose value is not visible in the span.
    Opaque,
}

/// First comma at bracket depth zero in `[start, end)`, skipping strings.
fn first_top_level_comma(
    text: &str,
    start: usize,
    end: usize,
    language: AnchorLanguage,
) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = start;
    while i < end {
        if let Some(after) = skip_string_literal_at(text, i, language) {
            i = after.min(end);
            continue;
        }
        if language == AnchorLanguage::Rust
            && bytes[i] == b'/'
            && matches!(bytes.get(i + 1), Some(b'/' | b'*'))
        {
            i = skip_rust_trivia(text, i, end);
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => return Some(i),
            _ => {}
        }
        i = next_char_boundary(text, i);
    }
    None
}

/// Split `[start, end)` on top-level commas, skipping strings.
fn split_top_level_commas(
    text: &str,
    start: usize,
    end: usize,
    language: AnchorLanguage,
) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut item = start;
    let mut from = start;
    while let Some(comma) = first_top_level_comma(text, from, end, language) {
        ranges.push((item, comma));
        item = comma + 1;
        from = comma + 1;
    }
    ranges.push((item, end));
    ranges
}

/// End of the Rust block comment starting at `idx` (`/*`), honoring nesting.
fn rust_block_comment_end(text: &str, idx: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = idx;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            depth += 1;
            i += 2;
            continue;
        }
        if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
            depth = depth.checked_sub(1)?;
            i += 2;
            if depth == 0 {
                return Some(i);
            }
            continue;
        }
        i += 1;
    }
    None
}

/// Skip Rust whitespace and comments at `pos`, bounded by `end`.
fn skip_rust_trivia(text: &str, pos: usize, end: usize) -> usize {
    let bytes = text.as_bytes();
    let mut i = pos;
    loop {
        while i < end && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i + 1 < end && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i += 2;
            while i < end && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 1 < end && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            match rust_block_comment_end(text, i) {
                Some(after) => {
                    i = after.min(end);
                    continue;
                }
                None => return end,
            }
        }
        return i;
    }
}

/// Trim Rust whitespace and comments from both ends of `[start, end)`.
fn trim_rust_trivia_range(text: &str, start: usize, end: usize) -> (usize, usize) {
    let mut first = None;
    let mut last_end = start;
    let mut i = start;
    while i < end {
        if let Some(after) = skip_string_literal_at(text, i, AnchorLanguage::Rust) {
            let after = after.min(end);
            first.get_or_insert(i);
            i = after;
            last_end = i;
            continue;
        }
        let next = skip_rust_trivia(text, i, end);
        if next >= end {
            break;
        }
        first.get_or_insert(next);
        if next > i {
            // Re-examine the first non-trivia byte: after a comment it may be
            // a string opener (or closer) that must go through the string
            // branch, never through the single-byte advance.
            i = next;
            continue;
        }
        i = next_char_boundary(text, i);
        last_end = i;
    }
    (first.unwrap_or(end), last_end)
}

/// Parse a Rust identifier at `pos`, unwrapping a raw identifier (`r#type`
/// is the identifier `type`). Returns the logical name and the offset after
/// the spelling.
fn rust_ident_at(text: &str, pos: usize, end: usize) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    if pos >= end || !is_ident_byte(bytes[pos]) || bytes[pos].is_ascii_digit() {
        return None;
    }
    let mut ident_end = pos;
    while ident_end < end && is_ident_byte(bytes[ident_end]) {
        ident_end += 1;
    }
    if &text[pos..ident_end] == "r" && bytes.get(ident_end) == Some(&b'#') {
        let raw_start = ident_end + 1;
        if raw_start < end && is_ident_byte(bytes[raw_start]) && !bytes[raw_start].is_ascii_digit()
        {
            let mut raw_end = raw_start;
            while raw_end < end && is_ident_byte(bytes[raw_end]) {
                raw_end += 1;
            }
            return Some((text[raw_start..raw_end].to_owned(), raw_end));
        }
    }
    Some((text[pos..ident_end].to_owned(), ident_end))
}

/// Decode the escapes of a non-raw Rust string literal body, mirroring the
/// adapter's string folding. Returns `None` for an invalid escape sequence.
fn rust_unescape_string(content: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = content.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next()? {
            '"' => out.push('"'),
            '\\' => out.push('\\'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            '0' => out.push('\0'),
            '\n' => {
                let rest: String = chars.as_str().chars().collect();
                let trimmed = rest.trim_start_matches([' ', '\t']);
                let skipped = rest.len() - trimmed.len();
                for _ in 0..skipped {
                    chars.next();
                }
            }
            'u' => {
                if chars.next()? != '{' {
                    return None;
                }
                let mut value = 0u32;
                let mut digits = 0usize;
                loop {
                    let ch = chars.next()?;
                    if ch == '}' {
                        break;
                    }
                    value = value.checked_mul(16)?.checked_add(ch.to_digit(16)?)?;
                    digits += 1;
                }
                if digits == 0 {
                    return None;
                }
                out.push(char::from_u32(value)?);
            }
            'x' => {
                let high = chars.next()?.to_digit(16)?;
                let low = chars.next()?.to_digit(16)?;
                out.push(char::from_u32(high * 16 + low)?);
            }
            other => out.push(other),
        }
    }
    Some(out)
}

/// Value of the Rust string literal at `start` whose raw content is
/// `content`: raw strings keep their content, normal strings decode escapes.
fn rust_literal_value(text: &str, start: usize, content: &str) -> Option<String> {
    if rust_raw_string_prefix(text, start).is_some() {
        return Some(content.to_owned());
    }
    rust_unescape_string(content)
}

/// Strip balanced parentheses enclosing the whole `[start, end)` range.
fn strip_enclosing_parens(text: &str, start: usize, end: usize) -> (usize, usize) {
    let mut start = start;
    let mut end = end;
    while text.as_bytes().get(start) == Some(&b'(') {
        let Some(close) = matching_paren(text, start, AnchorLanguage::Rust) else {
            break;
        };
        if close + 1 != end {
            break;
        }
        (start, end) = trim_rust_trivia_range(text, start + 1, close);
    }
    (start, end)
}

/// Parse a Rust path (`MCP_PATH`, `crate::api::PATH`, `::x::Y`, `r#type`) at
/// `[start, end)`, returning its segments and the offset after the path.
fn rust_anchor_const_path(text: &str, start: usize, end: usize) -> Option<(Vec<String>, usize)> {
    let bytes = text.as_bytes();
    let mut pos = skip_rust_trivia(text, start, end);
    if bytes.get(pos) == Some(&b':') && bytes.get(pos + 1) == Some(&b':') {
        pos += 2;
    }
    let mut segments = Vec::new();
    loop {
        pos = skip_rust_trivia(text, pos, end);
        let (segment, ident_end) = rust_ident_at(text, pos, end)?;
        segments.push(segment);
        pos = skip_rust_trivia(text, ident_end, end);
        if pos + 1 < end && bytes[pos] == b':' && bytes[pos + 1] == b':' {
            pos += 2;
            continue;
        }
        return Some((segments, pos));
    }
}

/// Fold a Rust compile-time string expression made only of string literals,
/// enclosing parentheses and `concat!(...)` (the forms `concat!` accepts).
fn rust_literal_expr(text: &str, start: usize, end: usize) -> Option<String> {
    let (start, end) = trim_rust_trivia_range(text, start, end);
    if start >= end {
        return None;
    }
    let (start, end) = strip_enclosing_parens(text, start, end);
    if start >= end {
        return None;
    }
    if let Some((content, after)) = string_literal_at(text, start, AnchorLanguage::Rust)
        && after == end
    {
        return rust_literal_value(text, start, content);
    }
    let (segments, after) = rust_anchor_const_path(text, start, end)?;
    if segments.len() != 1 || segments[0] != "concat" {
        return None;
    }
    let bytes = text.as_bytes();
    let mut bang = after;
    while bang < end && bytes[bang].is_ascii_whitespace() {
        bang += 1;
    }
    if bytes.get(bang) != Some(&b'!') {
        return None;
    }
    let mut open = bang + 1;
    while open < end && bytes[open].is_ascii_whitespace() {
        open += 1;
    }
    if bytes.get(open) != Some(&b'(') {
        return None;
    }
    let close = matching_paren(text, open, AnchorLanguage::Rust)?;
    if close + 1 != end {
        return None;
    }
    let mut value = String::new();
    for (part_start, part_end) in
        split_top_level_commas(text, open + 1, close, AnchorLanguage::Rust)
    {
        let (part_start, part_end) = trim_rust_trivia_range(text, part_start, part_end);
        if part_start >= part_end {
            continue;
        }
        value.push_str(&rust_literal_expr(text, part_start, part_end)?);
    }
    Some(value)
}

/// Collect `const`/`static` string declarations visible in `text`.
///
/// Only declarations whose initializer folds to a literal string are
/// recorded; a name declared twice with different values is dropped as
/// ambiguous. `static mut` is never recorded: its value can change.
fn rust_visible_consts(text: &str) -> HashMap<String, String> {
    let mut consts: HashMap<String, String> = HashMap::new();
    let mut ambiguous: HashSet<String> = HashSet::new();
    let bytes = text.as_bytes();
    let mut prev: Option<u8> = None;
    let mut i = 0usize;
    while i < text.len() {
        if let Some(after) = skip_string_literal_at(text, i, AnchorLanguage::Rust) {
            prev = Some(b'"');
            i = after;
            continue;
        }
        // Comments are not live code: a declaration mentioned only in a
        // comment must not shadow the real binding (the adapter skips them
        // too).
        if bytes[i] == b'/' && matches!(bytes.get(i + 1), Some(b'/' | b'*')) {
            i = skip_rust_trivia(text, i, text.len());
            prev = Some(b' ');
            continue;
        }
        // A raw identifier is one token and never a keyword (`r#const`).
        if bytes[i] == b'r'
            && bytes.get(i + 1) == Some(&b'#')
            && bytes.get(i + 2).is_some_and(|byte| is_ident_byte(*byte))
        {
            i += 2;
            while i < bytes.len() && is_ident_byte(bytes[i]) {
                i += 1;
            }
            prev = Some(b'x');
            continue;
        }
        if !is_ident_byte(bytes[i]) {
            prev = Some(bytes[i]);
            i = next_char_boundary(text, i);
            continue;
        }
        let word_start = i;
        while i < bytes.len() && is_ident_byte(bytes[i]) {
            i += 1;
        }
        let word = &text[word_start..i];
        if (word == "const" || word == "static")
            && !matches!(prev, Some(b'<' | b','))
            && let Some((name, value)) = rust_const_declaration(text, i)
        {
            match consts.get(&name) {
                Some(existing) if *existing != value => {
                    ambiguous.insert(name);
                }
                Some(_) => {}
                None => {
                    consts.insert(name, value);
                }
            }
        }
        prev = Some(bytes[i - 1]);
    }
    for name in ambiguous {
        consts.remove(&name);
    }
    consts
}

/// Parse `[mut] NAME: Type = <literal expr>;` after a `const`/`static`
/// keyword, returning the name and folded string value.
fn rust_const_declaration(text: &str, keyword_end: usize) -> Option<(String, String)> {
    let bytes = text.as_bytes();
    let mut pos = skip_rust_trivia(text, keyword_end, bytes.len());
    // `static mut` can be reassigned: never a stable string value.
    if text[pos..].starts_with("mut")
        && text[pos + 3..]
            .chars()
            .next()
            .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'))
    {
        return None;
    }
    let (name, name_end) = rust_ident_at(text, pos, bytes.len())?;
    pos = name_end;
    // Type annotation up to the initializer `=`.
    let mut depth = 0usize;
    let mut eq = None;
    while pos < bytes.len() {
        if bytes[pos] == b'/' && matches!(bytes.get(pos + 1), Some(b'/' | b'*')) {
            pos = skip_rust_trivia(text, pos, bytes.len());
            continue;
        }
        match bytes[pos] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b'}' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
            }
            b';' if depth == 0 => return None,
            b'=' if depth == 0 => {
                let prev = if pos > 0 { bytes[pos - 1] } else { 0 };
                let next = bytes.get(pos + 1).copied().unwrap_or(0);
                if !matches!(prev, b'=' | b'!' | b'<' | b'>') && next != b'=' && next != b'>' {
                    eq = Some(pos);
                    break;
                }
            }
            _ => {}
        }
        pos = next_char_boundary(text, pos);
    }
    let eq = eq?;
    let expr_start = eq + 1;
    let mut j = expr_start;
    let mut depth = 0usize;
    while j < bytes.len() {
        if bytes[j] == b'/' && matches!(bytes.get(j + 1), Some(b'/' | b'*')) {
            j = skip_rust_trivia(text, j, bytes.len());
            continue;
        }
        match bytes[j] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b'}' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
            }
            b';' if depth == 0 => {
                let value = rust_literal_expr(text, expr_start, j)?;
                return Some((name, value));
            }
            _ => {}
        }
        j = next_char_boundary(text, j);
    }
    None
}

/// Parse the path argument of a Rust `.route(...)` declaration into operands.
fn rust_path_parts(
    text: &str,
    start: usize,
    end: usize,
    consts: &HashMap<String, String>,
    parts: &mut Vec<RustPathPart>,
) -> bool {
    let (start, end) = trim_rust_trivia_range(text, start, end);
    if start >= end {
        return false;
    }
    let (start, end) = strip_enclosing_parens(text, start, end);
    if start >= end {
        return false;
    }
    if let Some((content, after)) = string_literal_at(text, start, AnchorLanguage::Rust)
        && after == end
    {
        let Some(value) = rust_literal_value(text, start, content) else {
            return false;
        };
        parts.push(RustPathPart::Literal(value));
        return true;
    }
    let Some((segments, after)) = rust_anchor_const_path(text, start, end) else {
        return false;
    };
    if after == end {
        let name = segments.last().expect("path has a segment");
        match consts.get(name) {
            Some(value) => parts.push(RustPathPart::Literal(value.clone())),
            None => parts.push(RustPathPart::Opaque),
        }
        return true;
    }
    // `concat!(...)`: only literal arguments are valid Rust.
    if segments.len() == 1 && segments[0] == "concat" {
        let bytes = text.as_bytes();
        let mut bang = after;
        while bang < end && bytes[bang].is_ascii_whitespace() {
            bang += 1;
        }
        let mut open = bang + 1;
        while open < end && bytes[open].is_ascii_whitespace() {
            open += 1;
        }
        if bytes.get(bang) == Some(&b'!')
            && bytes.get(open) == Some(&b'(')
            && let Some(close) = matching_paren(text, open, AnchorLanguage::Rust)
            && close + 1 == end
        {
            for (part_start, part_end) in
                split_top_level_commas(text, open + 1, close, AnchorLanguage::Rust)
            {
                let (part_start, part_end) = trim_rust_trivia_range(text, part_start, part_end);
                if part_start >= part_end {
                    continue;
                }
                let Some(value) = rust_literal_expr(text, part_start, part_end) else {
                    return false;
                };
                parts.push(RustPathPart::Literal(value));
            }
            return true;
        }
    }
    false
}

/// Whether `parts` is consistent with `expected`: literal chunks appear in
/// order and opaque operands stand for constants not visible in the span.
fn rust_path_parts_match(parts: &[RustPathPart], expected: &str) -> bool {
    let mut pos = 0usize;
    let mut wildcard_since_literal = false;
    let mut last_was_wildcard = false;
    for (index, part) in parts.iter().enumerate() {
        let last = index + 1 == parts.len();
        match part {
            RustPathPart::Opaque => {
                wildcard_since_literal = true;
                last_was_wildcard = true;
            }
            RustPathPart::Literal(literal) => {
                last_was_wildcard = false;
                if literal.is_empty() {
                    continue;
                }
                if expected[pos..].starts_with(literal.as_str()) {
                    pos += literal.len();
                } else if wildcard_since_literal {
                    // A gap is only justified by a preceding opaque operand.
                    let Some(at) = expected[pos..].find(literal.as_str()) else {
                        return false;
                    };
                    pos += at + literal.len();
                } else {
                    return false;
                }
                wildcard_since_literal = false;
                if last && pos != expected.len() {
                    return false;
                }
            }
        }
    }
    last_was_wildcard || pos == expected.len()
}

/// Standard `homeassistant.const` URL constants used when the constant
/// module itself is outside the scanned include scope.
const PYTHON_FRAMEWORK_STRING_CONSTANTS: &[(&str, &str)] = &[
    ("URL_ROOT", "/"),
    ("URL_API", "/api/"),
    ("URL_API_STREAM", "/api/stream"),
    ("URL_API_CORE_STATE", "/api/core/state"),
    ("URL_API_CONFIG", "/api/config"),
    ("URL_API_STATES", "/api/states"),
    ("URL_API_STATES_ENTITY", "/api/states/{}"),
    ("URL_API_EVENTS", "/api/events"),
    ("URL_API_EVENTS_EVENT", "/api/events/{}"),
    ("URL_API_SERVICES", "/api/services"),
    ("URL_API_SERVICES_SERVICE", "/api/services/{}/{}"),
    ("URL_API_COMPONENTS", "/api/components"),
    ("URL_API_ERROR_LOG", "/api/error_log"),
    ("URL_API_LOG_OUT", "/api/log_out"),
    ("URL_API_TEMPLATE", "/api/template"),
];

/// Resolve a known Home Assistant string constant by bare name.
pub(crate) fn python_framework_string_constant(name: &str) -> Option<&'static str> {
    PYTHON_FRAMEWORK_STRING_CONSTANTS
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .map(|(_, value)| *value)
}

/// One import binding scanned from a Python module's top-level statements.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PythonImportBinding {
    /// Module path for `from X import Y` (X), or the imported module path for
    /// `import X as Y` (`is_module = true`).
    pub(crate) module: String,
    /// Imported name for `from X import Y` (ignored for module imports).
    pub(crate) imported: String,
    pub(crate) alias: String,
    pub(crate) is_module: bool,
}

/// One top-level module binding event, recorded in source order.
#[derive(Clone, Debug)]
pub(crate) enum PythonTopLevelEvent {
    Import(PythonImportBinding),
    Assignment(String, String),
}

/// Top-level binding events (imports and assignments, in source order) of one
/// Python module.
#[derive(Clone, Debug, Default)]
pub(crate) struct PythonModuleScan {
    pub(crate) events: Vec<PythonTopLevelEvent>,
}

impl PythonModuleScan {
    /// Iterate the module's import bindings in source order.
    pub(crate) fn imports(&self) -> impl Iterator<Item = &PythonImportBinding> {
        self.events.iter().filter_map(|event| match event {
            PythonTopLevelEvent::Import(binding) => Some(binding),
            PythonTopLevelEvent::Assignment(..) => None,
        })
    }
}

/// Resolved static string constants of one Python module.
pub(crate) type PythonConstMap = HashMap<String, String>;

fn py_trim_outer_parens(mut text: &str) -> &str {
    loop {
        let trimmed = text.trim();
        if !trimmed.starts_with('(') {
            return trimmed;
        }
        if matching_paren(trimmed, 0, AnchorLanguage::Python) == Some(trimmed.len() - 1) {
            text = &trimmed[1..trimmed.len() - 1];
        } else {
            return trimmed;
        }
    }
}

fn py_skip_string_at(text: &str, idx: usize) -> Option<usize> {
    if !text.is_char_boundary(idx) {
        return None;
    }
    skip_string_literal_at(text, idx, AnchorLanguage::Python)
}

fn py_split_top_level_plus(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0isize;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = py_skip_string_at(text, i) {
            i = after.max(i + 1);
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'+' if depth == 0 => {
                parts.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(&text[start..]);
    parts
}

fn py_is_simple_identifier(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        && text
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
}

fn py_is_dotted_identifier(text: &str) -> bool {
    text.split('.').all(py_is_simple_identifier)
}

/// Remove `#` comments while preserving byte length and string contents.
fn py_strip_comments_preserve_len(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        if source.is_char_boundary(i)
            && let Some(start) = python_string_start_at(source, i)
        {
            let (_, _, after) = scan_python_string_literal(source, start);
            let after = after.max(i + 1).min(source.len());
            out.push_str(&source[i..after]);
            i = after;
            continue;
        }
        let Some(ch) = source[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn py_eval_adjacent_string_literals(
    text: &str,
    consts: &PythonConstMap,
    allow_fstrings: bool,
) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut saw = false;
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if !text.is_char_boundary(i) {
            return None;
        }
        let start = python_string_start_at(text, i)?;
        let (content_start, content_end, after) = scan_python_string_literal(text, start);
        if content_end >= bytes.len() {
            return None;
        }
        if start.is_f {
            if !allow_fstrings {
                return None;
            }
            out.push_str(&py_eval_fstring_const(
                &text[content_start..content_end],
                consts,
            )?);
        } else {
            out.push_str(&text[content_start..content_end]);
        }
        saw = true;
        i = after.max(i + 1);
    }
    saw.then_some(out)
}

/// Evaluate an expression made only of plain string literals (implicit
/// concatenation allowed, f-strings rejected).
pub(crate) fn eval_python_static_string_literal(expr: &str) -> Option<String> {
    let clean = py_strip_comments_preserve_len(expr);
    let trimmed = py_trim_outer_parens(clean.trim());
    if trimmed.is_empty() {
        return None;
    }
    py_eval_adjacent_string_literals(trimmed, &PythonConstMap::new(), false)
}

/// Evaluate a static Python constant expression: string literal(s), `+`
/// concatenation, simple f-strings, or dotted constant lookups.
pub(crate) fn eval_python_const_expr(expr: &str, consts: &PythonConstMap) -> Option<String> {
    let clean = py_strip_comments_preserve_len(expr);
    let trimmed = py_trim_outer_parens(clean.trim());
    if trimmed.is_empty() {
        return None;
    }
    if let Some(value) = py_eval_adjacent_string_literals(trimmed, consts, true) {
        return Some(value);
    }
    let parts = py_split_top_level_plus(trimmed);
    if parts.len() > 1 {
        let mut out = String::new();
        for part in parts {
            out.push_str(&eval_python_const_expr(part, consts)?);
        }
        return Some(out);
    }
    if py_is_dotted_identifier(trimmed) {
        return consts.get(trimmed).cloned();
    }
    None
}

fn py_eval_fstring_const(body: &str, consts: &PythonConstMap) -> Option<String> {
    let mut out = String::new();
    let mut chars = body.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                let mut field = String::new();
                let mut closed = false;
                for next in chars.by_ref() {
                    if next == '}' {
                        closed = true;
                        break;
                    }
                    field.push(next);
                }
                if !closed {
                    return None;
                }
                out.push_str(&eval_python_const_expr(&field, consts)?);
            }
            _ => out.push(ch),
        }
    }
    Some(out)
}

pub(crate) fn python_module_name(rel: &str) -> String {
    let mut_path = rel.strip_suffix(".py").unwrap_or(rel);
    let stripped = mut_path.strip_suffix("/__init__").unwrap_or(mut_path);
    let stripped = if stripped == "__init__" { "" } else { stripped };
    stripped.replace('/', ".")
}

fn python_current_package(rel: &str) -> String {
    let module = python_module_name(rel);
    if rel.ends_with("__init__.py") {
        module
    } else if let Some(pos) = module.rfind('.') {
        module[..pos].to_owned()
    } else {
        String::new()
    }
}

fn resolve_python_import_module(rel: &str, module_part: &str) -> String {
    let module_part = module_part.trim();
    let dots = module_part.chars().take_while(|ch| *ch == '.').count();
    let rest = &module_part[dots..];
    if dots == 0 {
        return rest.to_owned();
    }
    let mut package = python_current_package(rel);
    for _ in 1..dots {
        if let Some(pos) = package.rfind('.') {
            package.truncate(pos);
        } else {
            package.clear();
        }
    }
    if rest.is_empty() {
        package
    } else if package.is_empty() {
        rest.to_owned()
    } else {
        format!("{package}.{rest}")
    }
}

/// End byte offset of the logical Python statement starting at `start`.
/// Parenthesized multiline expressions and backslash continuations are
/// included; comments are ignored.
fn python_logical_statement_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = start.min(bytes.len());
    while i < bytes.len() {
        if let Some(after) = py_skip_string_at(text, i) {
            i = after.max(i + 1);
            continue;
        }
        match bytes[i] {
            b'#' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                if i >= bytes.len() {
                    return bytes.len();
                }
                if depth <= 0 {
                    return i;
                }
                i += 1;
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'\n' if depth <= 0 => {
                let mut k = i;
                if k > 0 && bytes[k - 1] == b'\r' {
                    k -= 1;
                }
                if k == 0 || bytes[k - 1] != b'\\' {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

fn py_find_top_level_colon(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = py_skip_string_at(text, i) {
            i = after.max(i + 1);
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b':' if depth == 0 => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

/// Scan a Python module's top-level assignments and imports. Multiline
/// logical statements (parenthesized or backslash-continued) are supported.
pub(crate) fn scan_python_module(rel: &str, source: &str) -> PythonModuleScan {
    let clean = py_strip_comments_preserve_len(source);
    let lines = line_ranges(&clean);
    let mut events = Vec::new();
    let mut line_idx = 0usize;
    while line_idx < lines.len() {
        let (start, end) = lines[line_idx];
        let line = &clean[start..end];
        let trimmed_line = line.trim_start();
        if trimmed_line.is_empty() || line.len() != trimmed_line.len() {
            line_idx += 1;
            continue;
        }
        let stmt_end = python_logical_statement_end(&clean, start);
        let stmt = clean[start..stmt_end].trim();
        let mut next = line_idx + 1;
        while next < lines.len() && lines[next].0 < stmt_end {
            next += 1;
        }
        let mut handled = false;
        if let Some(rest) = stmt.strip_prefix("from ") {
            if let Some(import_pos) = rest.find(" import ") {
                let module_part = rest[..import_pos].trim();
                let module = resolve_python_import_module(rel, module_part);
                let mut names = rest[import_pos + " import ".len()..].trim();
                if let Some(inner) = names.strip_prefix('(') {
                    names = inner.strip_suffix(')').unwrap_or(inner).trim();
                }
                for part in names.split(',') {
                    let part = part.trim();
                    if part.is_empty() || part == "*" {
                        continue;
                    }
                    let mut tokens = part.split_whitespace();
                    let Some(imported) = tokens.next() else {
                        continue;
                    };
                    let alias = match (tokens.next(), tokens.next()) {
                        (Some("as"), Some(alias)) => alias,
                        _ => imported,
                    };
                    events.push(PythonTopLevelEvent::Import(PythonImportBinding {
                        module: module.clone(),
                        imported: imported.to_owned(),
                        alias: alias.to_owned(),
                        is_module: false,
                    }));
                }
            }
            handled = true;
        } else if let Some(rest) = stmt.strip_prefix("import ") {
            for part in rest.split(',') {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                let mut tokens = part.split_whitespace();
                let Some(module) = tokens.next() else {
                    continue;
                };
                // `import pkg.consts` binds the dotted name `pkg.consts` (not
                // just `pkg`), so unaliased dotted imports keep their full
                // module path as the lookup prefix.
                let alias = match (tokens.next(), tokens.next()) {
                    (Some("as"), Some(alias)) => alias,
                    _ => module,
                };
                events.push(PythonTopLevelEvent::Import(PythonImportBinding {
                    module: module.to_owned(),
                    imported: String::new(),
                    alias: alias.to_owned(),
                    is_module: true,
                }));
            }
            handled = true;
        } else if stmt.starts_with("def ")
            || stmt.starts_with("async ")
            || stmt.starts_with("class ")
            || stmt.starts_with('@')
        {
            handled = true;
        }
        if !handled && let Some(eq) = find_top_level_assign_eq(stmt) {
            let left_raw = stmt[..eq].trim();
            let left = match py_find_top_level_colon(left_raw) {
                Some(colon) => left_raw[..colon].trim(),
                None => left_raw,
            };
            if py_is_simple_identifier(left) {
                let expr = stmt[eq + 1..].trim();
                if !expr.is_empty() {
                    events.push(PythonTopLevelEvent::Assignment(
                        left.to_owned(),
                        expr.to_owned(),
                    ));
                }
            }
        }
        line_idx = next.max(line_idx + 1);
    }
    PythonModuleScan { events }
}

fn python_scan_defines(scan: &PythonModuleScan, name: &str) -> bool {
    scan.events.iter().any(|event| match event {
        PythonTopLevelEvent::Assignment(candidate, _) => candidate == name,
        PythonTopLevelEvent::Import(binding) => binding.alias == name,
    })
}

/// Apply one import binding to `map` from the previous pass's `snapshot`
/// resolution.
///
/// `import X` / `import X as Y` (`is_module`) re-exports every constant of X
/// under `Y.<name>`; `from X import Y` binds X's `Y` constant, with the
/// built-in `homeassistant.const` table substituted only for names the module
/// itself does not define (mirrored for module imports).
fn apply_python_import_binding(
    binding: &PythonImportBinding,
    snapshot: &HashMap<String, PythonConstMap>,
    module_scans: &HashMap<String, PythonModuleScan>,
    map: &mut PythonConstMap,
) {
    if binding.is_module {
        if let Some(target) = snapshot.get(&binding.module) {
            for (key, value) in target {
                map.insert(format!("{}.{}", binding.alias, key), value.clone());
            }
        }
        if binding.module == "homeassistant.const" {
            for (name, value) in PYTHON_FRAMEWORK_STRING_CONSTANTS {
                if !python_const_module_defines(module_scans, name) {
                    map.insert(format!("{}.{}", binding.alias, name), (*value).to_owned());
                }
            }
        }
        return;
    }
    if binding.module == "homeassistant.const" {
        let defined = module_scans
            .get("homeassistant.const")
            .is_some_and(|scan| python_scan_defines(scan, &binding.imported));
        if !defined && let Some(value) = python_framework_string_constant(&binding.imported) {
            map.insert(binding.alias.clone(), value.to_owned());
        }
    }
    if let Some(target) = snapshot.get(&binding.module)
        && let Some(value) = target.get(&binding.imported)
    {
        map.insert(binding.alias.clone(), value.clone());
    }
    let submodule = format!("{}.{}", binding.module, binding.imported);
    if let Some(target) = snapshot.get(&submodule) {
        for (key, value) in target {
            map.insert(format!("{}.{}", binding.alias, key), value.clone());
        }
    }
}

/// Whether the scanned `homeassistant.const` module (repo-local or absent)
/// defines `name` itself; the built-in table only fills the gaps.
fn python_const_module_defines(
    module_scans: &HashMap<String, PythonModuleScan>,
    name: &str,
) -> bool {
    module_scans
        .get("homeassistant.const")
        .is_some_and(|scan| python_scan_defines(scan, name))
}

/// Fixed-point resolution of every scanned module's static string constants.
///
/// Python executes top-level statements in source order, so each pass applies
/// one module's import and assignment events sequentially: an assignment later
/// in the file overrides an earlier import binding (and vice versa), and the
/// last foldable assignment wins. Import events read the previous pass's
/// snapshot, keeping cycles convergent.
fn resolve_python_const_maps(
    module_scans: &HashMap<String, PythonModuleScan>,
) -> HashMap<String, PythonConstMap> {
    let mut resolved: HashMap<String, PythonConstMap> = module_scans
        .keys()
        .map(|module| (module.clone(), PythonConstMap::new()))
        .collect();
    let mut modules: Vec<String> = module_scans.keys().cloned().collect();
    modules.sort();
    for _ in 0..16 {
        let snapshot = resolved.clone();
        let mut next: HashMap<String, PythonConstMap> = HashMap::with_capacity(module_scans.len());
        let mut changed = false;
        for module in &modules {
            let scan = &module_scans[module];
            let mut map = PythonConstMap::new();
            for event in &scan.events {
                match event {
                    PythonTopLevelEvent::Import(binding) => {
                        apply_python_import_binding(binding, &snapshot, module_scans, &mut map);
                    }
                    PythonTopLevelEvent::Assignment(name, expr) => {
                        // A non-foldable assignment removes any earlier static
                        // value for that name (Python's last binding is what
                        // the class body would observe).
                        match eval_python_const_expr(expr, &map) {
                            Some(value) => {
                                map.insert(name.clone(), value);
                            }
                            None => {
                                map.remove(name);
                            }
                        }
                    }
                }
            }
            if snapshot.get(module) != Some(&map) {
                changed = true;
            }
            next.insert(module.clone(), map);
        }
        resolved = next;
        if !changed {
            break;
        }
    }
    resolved
}

/// Resolve module-level Python string constants for the given source files,
/// following imports across files in the set.
#[cfg(test)]
pub(crate) fn build_python_const_maps(sources: &[(String, String)]) -> Vec<PythonConstMap> {
    let module_names: Vec<String> = sources
        .iter()
        .map(|(rel, _)| python_module_name(rel))
        .collect();
    let mut module_scans: HashMap<String, PythonModuleScan> = HashMap::new();
    for ((rel, source), module) in sources.iter().zip(module_names.iter()) {
        if !module_scans.contains_key(module) {
            module_scans.insert(module.clone(), scan_python_module(rel, source));
        }
    }
    let resolved = resolve_python_const_maps(&module_scans);
    module_names
        .iter()
        .map(|module| resolved.get(module).cloned().unwrap_or_default())
        .collect()
}

fn load_repo_python_module(repo_root: &Path, module: &str) -> Option<(String, String)> {
    let segments: Vec<&str> = module.split('.').collect();
    if segments.is_empty() || segments.iter().any(|part| !py_is_simple_identifier(part)) {
        return None;
    }
    let base = segments.join("/");
    for rel in [format!("{base}.py"), format!("{base}/__init__.py")] {
        let full = repo_root.join(&rel);
        let Ok(canonical) = fs::canonicalize(&full) else {
            continue;
        };
        if !canonical.starts_with(repo_root) || !canonical.is_file() {
            continue;
        }
        let Ok(source) = fs::read_to_string(&canonical) else {
            continue;
        };
        return Some((rel, source));
    }
    None
}

/// Resolve module-level Python string constants for the given source files,
/// following repo-local imports (bounded) so the adapter and the citation
/// reader fold the same values even when imported modules sit outside the
/// discovery include scope (e.g. a repo-local `homeassistant/const.py`).
///
/// All given sources are scanned; imported modules not among them are loaded
/// from `repo_root` transitively, bounded to 128 extra modules. Returns one
/// map per input source, in input order.
pub(crate) fn resolve_python_const_maps_for_repo(
    repo_root: &Path,
    sources: &[(String, String)],
) -> Vec<PythonConstMap> {
    let canonical_root = fs::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());
    let mut scans: HashMap<String, PythonModuleScan> = HashMap::new();
    let mut queue: Vec<String> = Vec::new();
    let mut queued_modules: HashSet<String> = HashSet::new();
    fn queue_binding(
        binding: &PythonImportBinding,
        queue: &mut Vec<String>,
        queued: &mut HashSet<String>,
    ) {
        let mut candidates = vec![binding.module.clone()];
        if !binding.is_module {
            candidates.push(format!("{}.{}", binding.module, binding.imported));
        }
        for candidate in candidates {
            if candidate.is_empty() {
                continue;
            }
            if queued.insert(candidate.clone()) {
                queue.push(candidate);
            }
        }
    }
    for (rel, source) in sources {
        let module = python_module_name(rel);
        if scans.contains_key(&module) {
            continue;
        }
        let scan = scan_python_module(rel, source);
        for binding in scan.imports() {
            queue_binding(binding, &mut queue, &mut queued_modules);
        }
        scans.insert(module, scan);
    }
    let mut loaded = 0usize;
    while let Some(candidate) = queue.pop() {
        if loaded >= 128 || candidate.is_empty() || scans.contains_key(&candidate) {
            continue;
        }
        let Some((rel, source)) = load_repo_python_module(&canonical_root, &candidate) else {
            continue;
        };
        let module = python_module_name(&rel);
        if scans.contains_key(&module) {
            continue;
        }
        loaded += 1;
        let scan = scan_python_module(&rel, &source);
        for binding in scan.imports() {
            queue_binding(binding, &mut queue, &mut queued_modules);
        }
        scans.insert(module, scan);
    }
    let resolved = resolve_python_const_maps(&scans);
    sources
        .iter()
        .map(|(rel, _)| {
            resolved
                .get(&python_module_name(rel))
                .cloned()
                .unwrap_or_default()
        })
        .collect()
}

/// Resolve module-level Python constants for a cited file inside the repo,
/// following repo-local imports (bounded) so the reader and adapter fold the
/// same values.
pub(crate) fn resolve_python_consts_for_repo(
    repo_root: &Path,
    cited_rel: &str,
    cited_source: &str,
) -> PythonConstMap {
    resolve_python_const_maps_for_repo(
        repo_root,
        &[(cited_rel.to_owned(), cited_source.to_owned())],
    )
    .into_iter()
    .next()
    .unwrap_or_default()
}

fn find_top_level_assign_eq(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = py_skip_string_at(text, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if depth == 0 => {
                let prev = if i > 0 { bytes[i - 1] } else { 0 };
                let next = bytes.get(i + 1).copied().unwrap_or(0);
                if !matches!(prev, b'=' | b'!' | b'<' | b'>' | b':') && next != b'=' {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// A Python `class ...:` indentation-scoped block (1-based line range).
struct PythonClassBlock<'a> {
    start_line: usize,
    end_line: usize,
    text: &'a str,
}

/// Line index (0-based within `text`) containing the colon ending a class
/// header that starts at `start_line`.
fn python_class_header_end_line(text: &str, lines: &[(usize, usize)], start_line: usize) -> usize {
    let Some(&(start, _)) = lines.get(start_line) else {
        return start_line;
    };
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = start;
    while i < bytes.len() {
        if let Some(after) = py_skip_string_at(text, i) {
            i = after.max(i + 1);
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b':' if depth == 0 => {
                return lines
                    .iter()
                    .position(|&(line_start, line_end)| line_start <= i && i <= line_end)
                    .unwrap_or(start_line);
            }
            _ => {}
        }
        i += 1;
    }
    start_line
}

/// Extract Python `class ...:` blocks from comment-stripped text. A block runs
/// from the `class` line through the last non-blank line indented deeper than
/// the `class` line.
fn python_class_blocks(text: &str) -> Vec<PythonClassBlock<'_>> {
    let lines = line_ranges(text);
    let mut blocks = Vec::new();
    let mut i = 0usize;
    while i < lines.len() {
        let (start, end) = lines[i];
        let line = &text[start..end];
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if trimmed.starts_with("class ") || trimmed.starts_with("class\t") {
            let header_end = python_class_header_end_line(text, &lines, i);
            let mut j = header_end + 1;
            let mut last_content = i;
            while j < lines.len() {
                let (line_start, line_end) = lines[j];
                let body_line = &text[line_start..line_end];
                if body_line.trim().is_empty() {
                    j += 1;
                    continue;
                }
                let body_trimmed = body_line.trim_start();
                let body_indent = body_line.len() - body_trimmed.len();
                if body_indent <= indent {
                    break;
                }
                last_content = j;
                j += 1;
            }
            blocks.push(PythonClassBlock {
                start_line: i + 1,
                end_line: last_content + 1,
                text: &text[start..lines[last_content].1],
            });
            i = last_content + 1;
        } else {
            i += 1;
        }
    }
    blocks
}

struct PythonClassBodyLayout {
    body_start: usize,
    body_end: usize,
    body_indent: usize,
}

fn python_class_body_layout(
    block: &str,
    lines: &[(usize, usize)],
) -> Option<PythonClassBodyLayout> {
    let first = lines.first()?;
    let first_line = &block[first.0..first.1];
    let trimmed = first_line.trim_start();
    if !(trimmed.starts_with("class ") || trimmed.starts_with("class\t")) {
        return None;
    }
    let class_indent = first_line.len() - trimmed.len();
    let header_end = python_class_header_end_line(block, lines, 0);
    let mut body_start = None;
    let mut body_indent = None;
    let mut body_end = header_end;
    let mut j = header_end + 1;
    while j < lines.len() {
        let line = &block[lines[j].0..lines[j].1];
        if line.trim().is_empty() {
            j += 1;
            continue;
        }
        let line_trimmed = line.trim_start();
        let indent = line.len() - line_trimmed.len();
        if indent <= class_indent {
            break;
        }
        if body_start.is_none() {
            body_start = Some(j);
            body_indent = Some(indent);
        }
        body_end = j;
        j += 1;
    }
    Some(PythonClassBodyLayout {
        body_start: body_start?,
        body_end,
        body_indent: body_indent?,
    })
}

fn py_leading_ident(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut end = 0usize;
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    &text[..end]
}

fn python_def_line_name(trimmed: &str) -> Option<&str> {
    let rest = if let Some(after_async) = trimmed.strip_prefix("async") {
        if !after_async.starts_with(char::is_whitespace) {
            return None;
        }
        let after_async = after_async.trim_start();
        let after_def = after_async.strip_prefix("def")?;
        if !after_def.starts_with(char::is_whitespace) && !after_def.starts_with('(') {
            return None;
        }
        after_def
    } else {
        let after_def = trimmed.strip_prefix("def")?;
        if !after_def.starts_with(char::is_whitespace) && !after_def.starts_with('(') {
            return None;
        }
        after_def
    };
    let name = py_leading_ident(rest.trim_start());
    (!name.is_empty()).then_some(name)
}

fn is_python_handler_method_name(name: &str) -> bool {
    matches!(
        name,
        "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "websocket"
    )
}

fn py_matching_bracket(text: &str, open_idx: usize, open: u8, close: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_idx) != Some(&open) {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < bytes.len() {
        if let Some(after) = py_skip_string_at(text, i) {
            i = after.max(i + 1);
            continue;
        }
        if bytes[i] == open {
            depth += 1;
        } else if bytes[i] == close {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Split `text` on commas at bracket depth 0, skipping string literals.
fn py_split_top_level_commas(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0isize;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = py_skip_string_at(text, i) {
            i = after.max(i + 1);
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b',' if depth == 0 => {
                parts.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(&text[start..]);
    parts
}

/// Static route paths of a class `extra_urls = [...]` / `(...)` declaration.
///
/// Mirrors the adapter's `parse_extra_urls`: the bracket must directly follow
/// `=`, the region is split on top-level commas, and an element counts only
/// when it consists solely of static string literals (implicit concatenation
/// joined). Concatenation operands, f-strings, ternaries and other dynamic
/// elements are rejected rather than mined for literal fragments.
fn python_extra_url_literal_paths(expr: &str) -> Vec<String> {
    let clean = py_strip_comments_preserve_len(expr);
    let trimmed = clean.trim();
    let (open, close) = match trimmed.as_bytes().first() {
        Some(b'[') => (b'[', b']'),
        Some(b'(') => (b'(', b')'),
        _ => return Vec::new(),
    };
    let Some(close_idx) = py_matching_bracket(trimmed, 0, open, close) else {
        return Vec::new();
    };
    let inner = &trimmed[1..close_idx];
    let empty = PythonConstMap::new();
    let mut paths = Vec::new();
    for element in py_split_top_level_commas(inner) {
        let element = element.trim();
        if element.is_empty() {
            continue;
        }
        if let Some(value) = py_eval_adjacent_string_literals(element, &empty, false) {
            paths.push(value);
        }
    }
    paths
}

/// Primary span-anchor extraction for a class `url =` value: evaluate the whole
/// RHS as a static Python expression with no module constants (plain string
/// literals, implicit concatenation, `+` concatenation of literals and
/// constant-only f-strings). A literal prefix of a dynamic expression
/// (`"/api/real" + suffix`, a ternary, ...) yields `None` instead of anchoring
/// the prefix.
fn python_bare_url_literal(expr: &str) -> Option<String> {
    let clean = py_strip_comments_preserve_len(expr);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return None;
    }
    eval_python_const_expr(trimmed, &PythonConstMap::new())
}

struct PythonClassBodyRoutes {
    paths: Vec<String>,
    url_folded: bool,
    handler_names: Vec<String>,
}

/// Extract class-body-level route paths, handler method names, and whether
/// the class `url` RHS is a non-literal expression (folded constant). Method
/// bodies and nested classes are skipped by requiring class-body indentation.
fn python_class_body_routes(
    block: &str,
    consts: &PythonConstMap,
    resolve_consts: bool,
) -> Option<PythonClassBodyRoutes> {
    let lines = line_ranges(block);
    let layout = python_class_body_layout(block, &lines)?;
    let mut last_url_path: Option<String> = None;
    let mut url_folded = false;
    let mut extra_paths: Vec<String> = Vec::new();
    let mut handler_names: Vec<String> = Vec::new();
    let mut idx = layout.body_start;
    while idx <= layout.body_end {
        let (line_start, line_end) = lines[idx];
        let line = &block[line_start..line_end];
        if line.trim().is_empty() {
            idx += 1;
            continue;
        }
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if indent != layout.body_indent {
            idx += 1;
            continue;
        }
        if let Some(name) = python_def_line_name(trimmed) {
            let lower = name.to_ascii_lowercase();
            if is_python_handler_method_name(&lower) && !handler_names.contains(&lower) {
                handler_names.push(lower);
            }
            idx += 1;
            continue;
        }
        let stmt_end = python_logical_statement_end(block, line_start).min(block.len());
        let stmt = &block[line_start..stmt_end];
        let stmt_trimmed = stmt.trim_start();
        let ident = py_leading_ident(stmt_trimmed);
        if ident == "url" || ident == "extra_urls" {
            let ident_start = stmt.len() - stmt_trimmed.len();
            let ident_end = ident_start + ident.len();
            if let Some(eq) = assignment_eq_position(stmt, ident_end) {
                let expr = stmt[eq + 1..].trim();
                if ident == "url" {
                    if resolve_consts {
                        let literal = eval_python_static_string_literal(expr);
                        url_folded = literal.is_none();
                        last_url_path = eval_python_const_expr(expr, consts);
                    } else {
                        url_folded = false;
                        last_url_path = python_bare_url_literal(expr);
                    }
                } else {
                    extra_paths = python_extra_url_literal_paths(expr);
                }
            }
        }
        let mut next = idx + 1;
        while next < lines.len() && lines[next].0 < stmt_end {
            next += 1;
        }
        idx = next.max(idx + 1);
    }
    let mut paths = Vec::new();
    if let Some(path) = last_url_path {
        paths.push(path);
    }
    for path in extra_paths {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    Some(PythonClassBodyRoutes {
        paths,
        url_folded,
        handler_names,
    })
}

fn python_class_operation_anchor_matches(
    full_text: &str,
    consts: &PythonConstMap,
    start_line: u32,
    end_line: u32,
    method: &str,
    path: &str,
) -> bool {
    if method.is_empty() || path.is_empty() {
        return false;
    }
    let stripped_full = strip_comments(full_text, false);
    let span_lines: Vec<&str> = stripped_full.lines().collect();
    let first = (start_line as usize).saturating_sub(1);
    let last = (end_line as usize).min(span_lines.len());
    if first >= last {
        return false;
    }
    let span_text = span_lines[first..last].join("\n");
    if !handler_definition_matches(&span_text, method, AnchorLanguage::Python) {
        return false;
    }
    let blocks = python_class_blocks(&stripped_full);
    let Some(block) = blocks
        .iter()
        .filter(|block| {
            block.start_line <= start_line as usize && end_line as usize <= block.end_line
        })
        .min_by_key(|block| block.end_line - block.start_line)
    else {
        return false;
    };
    let Some(routes) = python_class_body_routes(block.text, consts, true) else {
        return false;
    };
    if !routes
        .handler_names
        .iter()
        .any(|name| name.eq_ignore_ascii_case(method))
    {
        return false;
    }
    // Mirror the adapter's fallback gate: only multi-method views or folded
    // constant URLs may be anchored from the full class block when the URL is
    // absent from the cited span. A single-method literal-URL view must carry
    // the URL in the cited span.
    if routes.handler_names.len() <= 1 && !routes.url_folded {
        return false;
    }
    routes.paths.iter().any(|candidate| candidate == path)
}

/// Extract route-path string values assigned in a class or fallback block:
/// the value assigned to `url =` plus any static entries in an
/// `extra_urls = [...]` list or tuple. Handler-body strings are never
/// considered.
///
/// Python applies the same static-only rule as the class-body anchor: the
/// whole RHS is evaluated with no module constants, so a literal fragment of
/// a concatenated or dynamic expression (`url = "/api/real" + suffix`) never
/// anchors. Other languages read the first string literal of the assignment,
/// matching their historical span anchors.
fn block_route_paths(block: &str, language: AnchorLanguage) -> Vec<String> {
    let spans = find_string_spans(block, language);
    let mut paths = Vec::new();
    if language == AnchorLanguage::Python {
        if let Some(value) = python_assignment_url_path(block, &spans) {
            paths.push(value);
        }
        paths.extend(python_assignment_extra_url_paths(block, &spans));
        return paths;
    }
    if let Some(value) = assignment_string_value(block, "url", &spans, language) {
        paths.push(value.to_owned());
    }
    for value in assignment_string_list_values(block, "extra_urls", &spans, language) {
        paths.push(value.to_owned());
    }
    paths
}

/// Fully static `url =` value in a Python block (no module constants):
/// the whole RHS must evaluate, mirroring [`python_bare_url_literal`].
fn python_assignment_url_path(block: &str, spans: &[StringSpan]) -> Option<String> {
    let empty = PythonConstMap::new();
    let mut start = 0;
    while let Some(rel) = block[start..].find("url") {
        let idx = start + rel;
        let end = idx + "url".len();
        if left_ident_boundary(block, idx)
            && right_ident_boundary(block, end)
            && !occurrence_in_string(spans, idx, end)
            && let Some(eq) = assignment_eq_position(block, end)
        {
            let stmt_end = python_logical_statement_end(block, eq + 1);
            let expr = block[eq + 1..stmt_end].trim();
            if let Some(value) = eval_python_const_expr(expr, &empty) {
                return Some(value);
            }
        }
        start = next_char_boundary(block, idx);
        if start >= block.len() {
            break;
        }
    }
    None
}

/// Static `extra_urls = [...]` entries in a Python block, mirroring
/// [`python_extra_url_literal_paths`].
fn python_assignment_extra_url_paths(block: &str, spans: &[StringSpan]) -> Vec<String> {
    let mut paths = Vec::new();
    let mut start = 0;
    while let Some(rel) = block[start..].find("extra_urls") {
        let idx = start + rel;
        let end = idx + "extra_urls".len();
        if left_ident_boundary(block, idx)
            && right_ident_boundary(block, end)
            && !occurrence_in_string(spans, idx, end)
            && let Some(eq) = assignment_eq_position(block, end)
        {
            let stmt_end = python_logical_statement_end(block, eq + 1);
            paths.extend(python_extra_url_literal_paths(
                block[eq + 1..stmt_end].trim(),
            ));
        }
        start = next_char_boundary(block, idx);
        if start >= block.len() {
            break;
        }
    }
    paths
}

/// Position of the `=` following an identifier, skipping an optional Python
/// annotation (`url: str = ...`, `url: dict[str, str] = ...`) and whitespace.
fn assignment_eq_position(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = from;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if bytes.get(i) == Some(&b':') && bytes.get(i + 1) != Some(&b':') {
        i += 1;
        let mut depth = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                b'=' if depth == 0 && bytes.get(i + 1) != Some(&b'=') => return Some(i),
                _ => {}
            }
            i += 1;
        }
        return None;
    }
    (bytes.get(i) == Some(&b'=') && bytes.get(i + 1) != Some(&b'=')).then_some(i)
}

/// Find the string literal value assigned to `ident = "..."` (or
/// `ident: annotation = "..."`) outside strings.
fn assignment_string_value<'a>(
    text: &'a str,
    ident: &str,
    spans: &[StringSpan],
    language: AnchorLanguage,
) -> Option<&'a str> {
    let bytes = text.as_bytes();
    let mut start = 0;
    while let Some(rel) = text[start..].find(ident) {
        let idx = start + rel;
        let end = idx + ident.len();
        if left_ident_boundary(text, idx)
            && right_ident_boundary(text, end)
            && !occurrence_in_string(spans, idx, end)
            && let Some(eq) = assignment_eq_position(text, end)
        {
            let mut i = eq + 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if let Some((value, _)) = string_literal_at(text, i, language) {
                return Some(value);
            }
        }
        start = next_char_boundary(text, idx);
        if start >= text.len() {
            break;
        }
    }
    None
}

/// Find string literal entries in an `ident = [ "..." , ... ]` list or
/// `ident = ( "...", )` tuple outside strings.
fn assignment_string_list_values<'a>(
    text: &'a str,
    ident: &str,
    spans: &[StringSpan],
    language: AnchorLanguage,
) -> Vec<&'a str> {
    let mut values = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0;
    while let Some(rel) = text[start..].find(ident) {
        let idx = start + rel;
        let end = idx + ident.len();
        if left_ident_boundary(text, idx)
            && right_ident_boundary(text, end)
            && !occurrence_in_string(spans, idx, end)
            && let Some(eq) = assignment_eq_position(text, end)
        {
            let mut i = eq + 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let close_delim = match bytes.get(i) {
                Some(b'[') => Some(b']'),
                Some(b'(') => Some(b')'),
                _ => None,
            };
            if let Some(close_delim) = close_delim {
                let mut j = i + 1;
                while j < bytes.len() {
                    if bytes[j] == close_delim {
                        break;
                    }
                    if let Some((value, after)) = string_literal_at(text, j, language) {
                        values.push(value);
                        j = after;
                        continue;
                    }
                    j = next_char_boundary(text, j);
                }
            }
        }
        start = next_char_boundary(text, idx);
        if start >= text.len() {
            break;
        }
    }
    values
}

/// Fallback for spans with no `.route(...)` declarations and no `class ...:`
/// headers: require path and handler definition in the same contiguous
/// indentation block, and fail closed when the span carries multiple
/// route-path assignments (ambiguous multi-view content).
fn fallback_operation_matches(
    text: &str,
    method: &str,
    path: &str,
    language: AnchorLanguage,
) -> bool {
    if count_url_assignments(text, language) > 1 || count_assigned_path_literals(text, language) > 1
    {
        return false;
    }
    let blocks = indentation_block_slices(text);
    if blocks.is_empty() {
        return false;
    }
    blocks.iter().any(|block| {
        block_route_paths(block, language)
            .iter()
            .any(|candidate| candidate == path)
            && handler_definition_matches(block, method, language)
    })
}

/// Count `url = ...` assignments outside string literals.
fn count_url_assignments(text: &str, language: AnchorLanguage) -> usize {
    let spans = find_string_spans(text, language);
    let mut count = 0;
    let mut start = 0;
    while let Some(rel) = text[start..].find("url") {
        let idx = start + rel;
        let end = idx + "url".len();
        if left_ident_boundary(text, idx)
            && right_ident_boundary(text, end)
            && !occurrence_in_string(&spans, idx, end)
            && assignment_eq_position(text, end).is_some()
        {
            count += 1;
        }
        start = next_char_boundary(text, idx);
        if start >= text.len() {
            break;
        }
    }
    count
}

/// Count string literals starting with `/` that are directly assigned with `=`.
fn count_assigned_path_literals(text: &str, language: AnchorLanguage) -> usize {
    let spans = find_string_spans(text, language);
    let bytes = text.as_bytes();
    let mut count = 0;
    for span in &spans {
        if !text[span.content_start..span.content_end].starts_with('/') {
            continue;
        }
        let Some(quote_idx) = span.content_start.checked_sub(1) else {
            continue;
        };
        let mut i = quote_idx;
        while i > 0 && bytes[i - 1].is_ascii_whitespace() {
            i -= 1;
        }
        if i > 0 {
            let eq = i - 1;
            if bytes[eq] == b'=' && (eq == 0 || !matches!(bytes[eq - 1], b'=' | b'!' | b'<' | b'>'))
            {
                count += 1;
            }
        }
    }
    count
}

/// Split comment-stripped text into contiguous indentation blocks: blank lines
/// stay inside the open block, nested lines extend the block, and a dedent to
/// a shallower indentation starts a new block.
fn indentation_block_slices(text: &str) -> Vec<&str> {
    let lines = line_ranges(text);
    let mut blocks = Vec::new();
    let mut block_start: Option<usize> = None;
    let mut block_end = 0usize;
    let mut prev_indent: Option<usize> = None;
    for &(start, end) in &lines {
        let line = &text[start..end];
        if line.trim().is_empty() {
            continue;
        }
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if let Some(prev) = prev_indent
            && indent < prev
            && let Some(bs) = block_start
        {
            blocks.push(&text[bs..block_end]);
            block_start = Some(start);
        } else if block_start.is_none() {
            block_start = Some(start);
        }
        block_end = end;
        prev_indent = Some(indent);
    }
    if let Some(bs) = block_start {
        blocks.push(&text[bs..block_end]);
    }
    blocks
}

/// Extract balanced `.route(...)` declaration slices from comment-stripped
/// text. `.route` tokens inside quoted string literals are ignored,
/// parentheses inside quoted strings are ignored, and malformed declarations
/// whose `(` never closes are discarded (fail closed) rather than extended to
/// the end of the span.
fn route_declaration_slices(text: &str, language: AnchorLanguage) -> Vec<&str> {
    let mut slices = Vec::new();
    let bytes = text.as_bytes();
    let strings = find_string_spans(text, language);
    let mut search = 0;
    while search < text.len() {
        let Some(rel) = text[search..].find(".route") else {
            break;
        };
        let start = search + rel;
        let token_end = start + ".route".len();
        if occurrence_in_string(&strings, start, token_end) {
            search = next_char_boundary(text, start);
            continue;
        }
        let mut open = token_end;
        while open < bytes.len() && bytes[open].is_ascii_whitespace() {
            open += 1;
        }
        if bytes.get(open) == Some(&b'(') {
            let Some(close) = matching_paren(text, open, language) else {
                // Malformed declaration: discard it and keep scanning.
                search = open + 1;
                continue;
            };
            let end = close + 1;
            slices.push(&text[start..end]);
            search = end;
        } else {
            search = token_end;
        }
    }
    slices
}

/// Byte index of the `)` matching the `(` at `open_idx`.
///
/// Quoted literals are skipped using the language-aware scanner: Rust raw
/// strings/char literals and double-quoted strings are skipped, lifetimes are
/// ordinary characters; Python single-quoted strings are skipped whole.
/// Unterminated double/raw strings fail closed (`None`).
fn matching_paren(text: &str, open_idx: usize, language: AnchorLanguage) -> Option<usize> {
    if language == AnchorLanguage::JavaScript {
        return js_matching_paren(text, open_idx);
    }
    if language == AnchorLanguage::Go {
        return go_matching_paren(text, open_idx);
    }
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < bytes.len() {
        if let AnchorLanguage::Other(family) = language
            && lexical::string_span_at(family, text, i).is_some()
        {
            i = closed_literal_at(text, i, family)?.1;
            continue;
        }
        if language == AnchorLanguage::Rust
            && let Some((content_start, hashes)) = rust_raw_string_prefix(text, i)
        {
            let (_, after_end) = find_raw_string_close(text, content_start, hashes)?;
            i = after_end;
            continue;
        }
        if language == AnchorLanguage::Rust
            && bytes[i] == b'/'
            && matches!(bytes.get(i + 1), Some(b'/' | b'*'))
        {
            i = skip_rust_trivia(text, i, bytes.len());
            continue;
        }
        match bytes[i] {
            b'"' => {
                let close = closing_double_quote(text, i + 1)?;
                i = close + 1;
                continue;
            }
            b'\'' => {
                if let Some(close) = closing_single_quote_on_line(text, i + 1, language) {
                    i = close + 1;
                    continue;
                }
            }
            b'(' => depth += 1,
            b')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Whether a `.route(...)` declaration contains a top-level method expression
/// for `method`: the method token must be outside strings and at paren depth 1
/// inside the declaration (so chained `.post(` after `get(...)` counts, while
/// calls inside handler closures/bodies at deeper depth do not).
fn route_declaration_method_matches(
    declaration: &str,
    method: &str,
    language: AnchorLanguage,
) -> bool {
    if method.is_empty() {
        return false;
    }
    let Some(open) = declaration.find('(') else {
        return false;
    };
    let bytes = declaration.as_bytes();
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        if let Some(after) = skip_string_literal_at(declaration, i, language) {
            i = after;
            continue;
        }
        // Rust comments are trivia: a quote, `#` or `//` inside one is not
        // code and must not mask the method expression after it.
        if language == AnchorLanguage::Rust
            && bytes[i] == b'/'
            && matches!(bytes.get(i + 1), Some(b'/' | b'*'))
        {
            i = skip_rust_trivia(declaration, i, bytes.len());
            continue;
        }
        match bytes[i] {
            b'(' => {
                depth += 1;
                i += 1;
                continue;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                i += 1;
                continue;
            }
            _ => {}
        }
        if depth == 1 && method_token_at(declaration, i, method) {
            return true;
        }
        i = next_char_boundary(declaration, i);
    }
    false
}

/// Whether a Python class/fallback block defines a handler for `method`:
/// `def get(`, `async def post(`, etc. Arbitrary calls in handler bodies
/// (`post(event)`) do not count.
fn handler_definition_matches(block: &str, method: &str, language: AnchorLanguage) -> bool {
    if method.is_empty() {
        return false;
    }
    let spans = find_string_spans(block, language);
    let lower_text = block.to_ascii_lowercase();
    let lower_method = method.to_ascii_lowercase();
    let mut start = 0;
    while let Some(rel) = lower_text[start..].find(&lower_method) {
        let idx = start + rel;
        let end = idx + lower_method.len();
        if !occurrence_in_string(&spans, idx, end)
            && method_token_at(block, idx, method)
            && preceded_by_def_keyword(block, idx)
        {
            return true;
        }
        start = next_char_boundary(&lower_text, idx);
        if start >= lower_text.len() {
            break;
        }
    }
    false
}

/// Whether the method token at `idx` has token boundaries and call/turbofish
/// syntax (`(` or `::<` after optional whitespace).
fn method_token_at(text: &str, idx: usize, method: &str) -> bool {
    let end = idx + method.len();
    let Some(slice) = text.get(idx..end) else {
        return false;
    };
    if !slice.eq_ignore_ascii_case(method) {
        return false;
    }
    let is_boundary = |ch: char| !(ch.is_alphanumeric() || ch == '_' || ch == '/');
    let left_ok = text[..idx].chars().next_back().is_none_or(is_boundary);
    let right_ok = text[end..].chars().next().is_none_or(is_boundary);
    left_ok && right_ok && has_method_call_syntax(text, end)
}

/// Whether the identifier ending at `idx` is immediately preceded (ignoring
/// ASCII whitespace) by the `def` keyword.
fn preceded_by_def_keyword(text: &str, idx: usize) -> bool {
    let bytes = text.as_bytes();
    let mut i = idx;
    while i > 0 && bytes[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    let end = i;
    while i > 0 && is_ident_byte(bytes[i - 1]) {
        i -= 1;
    }
    i < end && &text[i..end] == "def" && left_ident_boundary(text, i)
}

/// Extract Python `class ...:` indentation-scoped blocks from comment-stripped
/// text. A block runs from the `class` line through the last non-blank line
/// indented deeper than the `class` line.
fn class_block_slices(text: &str) -> Vec<&str> {
    python_class_blocks(text)
        .into_iter()
        .map(|block| block.text)
        .collect()
}

fn line_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start = 0;
    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            ranges.push((start, idx));
            start = idx + 1;
        }
    }
    if start <= text.len() {
        ranges.push((start, text.len()));
    }
    ranges
}

/// Rule-5 anchor for fields, parameters, headers and `$ref` targets.
///
/// Identifier-boundary matching (`\b<name>\b` semantics over Unicode
/// alphanumeric characters and `_`, without a regex crate) is applied to code
/// occurrences outside string literals, so identifiers mentioned only inside
/// ordinary strings (`error!("id")`, log messages) never anchor a field.
/// Inside string literals, a name matches only in explicit serialization
/// positions:
///
/// - dict/JSON key position: `"<name>"` / `'<name>'` followed by `:`; or
/// - Rust `serde` wire-name attribute context: `#[serde(rename = "<name>")]`,
///   `#[serde(tag = "<name>")]`, or `#[serde(content = "<name>")]`
///   (preserved by rule 4's comment stripping); or
/// - Go struct-tag position: `json:"<name>"` / `json:"<name>,omitempty"`
///   inside a raw-string tag; or
/// - Pydantic field alias position: `alias="<name>"` as a keyword argument of
///   a `Field`/`Query`/`Path`/`Header`/`Cookie`/`Body`/`Form`/`File` call.
#[must_use]
pub fn identifier_anchor_matches(text: &str, name: &str) -> bool {
    identifier_anchor_matches_in(text, name, AnchorLanguage::Rust)
}

/// Language-aware [`identifier_anchor_matches`].
#[must_use]
pub fn identifier_anchor_matches_in(text: &str, name: &str, language: AnchorLanguage) -> bool {
    if name.is_empty() {
        return false;
    }
    let strings = find_string_spans(text, language);
    contains_identifier_outside_strings(text, name, &strings, language)
        || contains_serde_wire_name(text, name)
        || contains_quoted_key(text, name, &strings)
        || (language == AnchorLanguage::Go && contains_go_parameter_lookup(text, name, &strings))
        || (language == AnchorLanguage::Go && contains_go_json_tag_wire_name(text, name, &strings))
        || (language == AnchorLanguage::Python
            && contains_python_alias_wire_name(text, name, &strings))
}

/// Whether `text` anchors the parameter `name` in `location`, where
/// `identifier` is what the older rule says of the same text. In a language
/// whose lookups are not known, that answer stands.
#[must_use]
pub fn parameter_anchor_matches_in(
    text: &str,
    name: &str,
    location: ParameterLocation,
    identifier: bool,
    language: AnchorLanguage,
) -> bool {
    let Some(syntax) = lookup_syntax(language) else {
        return identifier;
    };
    if name.is_empty() {
        return false;
    }
    let literals = literal_spans(text, language);
    param_source::anchors(syntax, text, &literals, name, location, identifier)
}

/// Whether `text` has a call that sets or reads the header `name`, where
/// `other` is what the older rule says of the same text.
fn header_anchor_matches_in(
    text: &str,
    name: &str,
    header_use: HeaderUse,
    other: bool,
    language: AnchorLanguage,
) -> bool {
    if other || name.is_empty() {
        return other;
    }
    lookup_syntax(language).is_some_and(|syntax| {
        let literals = literal_spans(text, language);
        param_source::header_anchors(syntax, text, &literals, name, header_use, other)
    })
}

/// Like [`header_anchor_matches_in`], merging repo-confined constant/default
/// bindings extracted from the cited file, same-package siblings, and
/// referenced packages (issue #211).
fn header_anchor_matches_with(
    text: &str,
    name: &str,
    header_use: HeaderUse,
    other: bool,
    language: AnchorLanguage,
    extra: &param_source::ExtractedBindings,
) -> bool {
    if other || name.is_empty() {
        return other;
    }
    lookup_syntax(language).is_some_and(|syntax| {
        let literals = literal_spans(text, language);
        let mut merged = param_source::ExtractedBindings::extract(syntax, text, &literals);
        merged.merge(extra.clone());
        let bindings = merged.into_bindings();
        param_source::header_anchors_with(
            syntax, text, &literals, name, header_use, other, &bindings,
        )
    })
}

/// Bounds for repo-confined header-constant resolution (issue #211).
const MAX_HEADER_BINDING_FILES: usize = 32;
const MAX_HEADER_BINDING_BYTES: usize = 512 * 1024;
const MAX_HEADER_BINDING_PARENT_LEVELS: usize = 4;

fn is_test_source_file(file_name: &str) -> bool {
    file_name.ends_with("_test.go")
        || file_name.ends_with("_tests.blood")
        || file_name.ends_with("_test.blood")
        || file_name.ends_with("_test.rs")
        || file_name.ends_with("_test.py")
        || file_name.starts_with("test_")
        || file_name.contains(".test.")
        || file_name.contains(".spec.")
}

/// Extract declared Blood `namespace a.b.c` names from comment-stripped text.
fn blood_declared_namespace(text: &str) -> Option<&str> {
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("namespace ") {
            let ns = rest.split_whitespace().next().unwrap_or("");
            if !ns.is_empty()
                && ns
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
            {
                return Some(ns);
            }
        }
    }
    None
}

/// Collect dotted package prefixes (e.g. `keel.gate`, `keel.gate.http`) that
/// appear in qualified references inside comment-stripped Blood text.
fn blood_referenced_prefixes(text: &str) -> BTreeSet<String> {
    let mut prefixes = BTreeSet::new();
    let bytes = text.as_bytes();
    let is_id = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut i = 0usize;
    while i < bytes.len() {
        if !is_id(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        let mut parts: Vec<&str> = Vec::new();
        while i < bytes.len() {
            let pstart = i;
            while i < bytes.len() && is_id(bytes[i]) {
                i += 1;
            }
            if i == pstart {
                break;
            }
            parts.push(&text[pstart..i]);
            if i < bytes.len() && bytes[i] == b'.' && bytes.get(i + 1).is_some_and(|&b| is_id(b)) {
                i += 1;
            } else {
                break;
            }
        }
        // Only record chains with at least 2 segments, adding all proper
        // prefixes of length >= 2 (and skipping the declared namespace line).
        if parts.len() >= 2 {
            let line_start = text[..start].rfind('\n').map_or(0, |pos| pos + 1);
            if text[line_start..start]
                .trim_start()
                .starts_with("namespace")
            {
                continue;
            }
            for len in 2..parts.len() {
                prefixes.insert(parts[..len].join("."));
            }
        }
        if i == start {
            i += 1;
        }
    }
    prefixes
}

/// Collect Go import path strings from comment-stripped Go source.
fn go_import_paths(text: &str) -> BTreeSet<String> {
    let mut imports = BTreeSet::new();
    let mut in_block = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("import (") || trimmed == "import(" {
            in_block = true;
            continue;
        }
        if in_block {
            if trimmed.starts_with(')') {
                in_block = false;
                continue;
            }
            if let Some(path) = extract_quoted_go_import(trimmed) {
                imports.insert(path);
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("import ")
            && let Some(path) = extract_quoted_go_import(rest.trim())
        {
            imports.insert(path);
        }
    }
    imports
}

fn extract_quoted_go_import(line: &str) -> Option<String> {
    let start = line.find('"')? + 1;
    let end = start + line[start..].find('"')?;
    let path = &line[start..end];
    (!path.is_empty() && !path.contains("..")).then(|| path.to_owned())
}

/// List non-test regular files with extension `ext` directly inside `rel_dir`
/// (repo-relative), sorted deterministically. Never returns escaping paths.
fn list_same_ext_siblings(repo_root: &Path, rel_dir: &Path, ext: &str) -> Vec<String> {
    let abs_dir = if rel_dir.as_os_str().is_empty() {
        repo_root.to_path_buf()
    } else {
        repo_root.join(rel_dir)
    };
    let Ok(canonical_dir) = fs::canonicalize(&abs_dir) else {
        return Vec::new();
    };
    if !canonical_dir.starts_with(repo_root) || !canonical_dir.is_dir() {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(&canonical_dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if is_test_source_file(name_str) {
            continue;
        }
        let path = entry.path();
        if path.extension().and_then(OsStr::to_str) != Some(ext) {
            continue;
        }
        let rel = if rel_dir.as_os_str().is_empty() {
            PathBuf::from(name_str)
        } else {
            rel_dir.join(name_str)
        };
        if let Some(rel_str) = rel.to_str() {
            files.push(rel_str.replace('\\', "/"));
        }
    }
    files.sort();
    files
}

/// Whether `text` shows an allowed value, a bound or a pattern of the element
/// that is called one of `names`.
fn constraint_anchor_matches_in(
    text: &str,
    constraint: &Constraint,
    names: &[String],
    language: AnchorLanguage,
) -> bool {
    let literals = literal_spans(text, language);
    let language = value_language(language);
    match constraint {
        Constraint::Value(value) => value_source::value_anchors(language, text, &literals, value),
        Constraint::Pattern(pattern) => {
            value_source::pattern_anchors(language, text, &literals, pattern)
        }
        Constraint::Bound(bound, value) => {
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            value_source::bound_anchors(language, text, &literals, &names, *bound, value)
        }
    }
}

/// The language as [`crate::core::value_source`] knows it.
const fn value_language(language: AnchorLanguage) -> Language {
    match language {
        AnchorLanguage::Rust => Language::Rust,
        AnchorLanguage::Python => Language::Python,
        AnchorLanguage::JavaScript => Language::JavaScript,
        AnchorLanguage::Go => Language::Go,
        AnchorLanguage::Other(Family::CLike) => Language::Java,
        AnchorLanguage::Other(Family::CNested) => Language::Kotlin,
        AnchorLanguage::Other(Family::Csharp) => Language::Csharp,
        AnchorLanguage::Other(Family::Swift) => Language::Swift,
        AnchorLanguage::Other(Family::Php) => Language::Php,
        AnchorLanguage::Other(Family::Ruby) => Language::Ruby,
        AnchorLanguage::Other(_) => Language::Other,
    }
}

/// The language as [`crate::core::param_source`] knows it.
const fn lookup_syntax(language: AnchorLanguage) -> Option<Syntax> {
    Some(match language {
        AnchorLanguage::Rust => Syntax::Rust,
        AnchorLanguage::Python => Syntax::Python,
        AnchorLanguage::JavaScript => Syntax::JavaScript,
        AnchorLanguage::Go => Syntax::Go,
        AnchorLanguage::Other(Family::CLike) => Syntax::Java,
        AnchorLanguage::Other(Family::CNested) => Syntax::Kotlin,
        AnchorLanguage::Other(Family::Csharp) => Syntax::Csharp,
        AnchorLanguage::Other(Family::Php) => Syntax::Php,
        AnchorLanguage::Other(Family::Ruby) => Syntax::Ruby,
        AnchorLanguage::Other(Family::Blood) => Syntax::Blood,
        AnchorLanguage::Other(_) => return None,
    })
}

fn literal_spans(text: &str, language: AnchorLanguage) -> Vec<LiteralSpan> {
    find_string_spans(text, language)
        .iter()
        .map(|span| literal_span(text, *span))
        .collect()
}

/// Match a plain identifier outside string literals, without the serialization
/// and quoted-key exceptions used by element anchors. The input should already
/// have comments removed (for example by [`anchor_text_for_span`]).
#[must_use]
pub fn identifier_occurs_in_code(text: &str, name: &str, language: AnchorLanguage) -> bool {
    let strings = find_string_spans(text, language);
    contains_identifier_outside_strings(text, name, &strings, language)
}

/// Go parameter lookup in a string position: `URLParam(r, "id")`,
/// `r.PathValue("id")`, `Vars(r)["id"]`, `r.URL.Query().Get("q")`,
/// `r.Header.Get("X-Token")`, `r.FormValue("f")`.
///
/// This is the Go analogue of a serialization rename: the parameter name is
/// code evidence only when the literal is the lookup key of a recognized
/// router/request accessor. Arbitrary strings mentioning the name still never
/// anchor.
fn contains_go_parameter_lookup(text: &str, name: &str, spans: &[StringSpan]) -> bool {
    if name.is_empty() {
        return false;
    }
    spans.iter().any(|span| {
        (span.quote == b'"' || span.quote == b'`')
            && &text[span.content_start..span.content_end] == name
            && {
                let before = &text[..span.content_start.saturating_sub(1)];
                let callee = enclosing_callee(before, spans).unwrap_or("");
                match callee {
                    "URLParam" | "PathValue" | "FormValue" | "PostFormValue" => true,
                    "Get" => {
                        before.contains("Query()")
                            || before.contains("Header")
                            || before.contains("Form")
                    }
                    _ => false,
                }
            }
    })
}

/// Rust hand-parsed `key=value` lookup: `kv.strip_prefix("max=")`.
///
/// Handlers that take axum's `RawQuery` split the query string themselves, so
/// the wire name exists only inside this literal. It anchors a *parameter*
/// (never a schema field) when the whole literal is `<name>=` and it is the
/// sole argument of a `.strip_prefix(...)` method call. Any other string that
/// mentions the name still never anchors.
fn contains_rust_key_value_lookup(text: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    find_string_spans(text, AnchorLanguage::Rust)
        .iter()
        .any(|span| {
            let is_key = span.quote == b'"'
                && text[span.content_start..span.content_end].strip_suffix('=') == Some(name);
            if !is_key {
                return false;
            }
            let receiver = text[..span.content_start]
                .strip_suffix('"')
                .and_then(|before| before.trim_end().strip_suffix('('))
                .and_then(|before| before.trim_end().strip_suffix("strip_prefix"))
                .is_some_and(|before| before.trim_end().ends_with('.'));
            let sole_argument = text[span.content_end..]
                .strip_prefix('"')
                .map(str::trim_start)
                .map(|after| after.strip_prefix(',').map_or(after, str::trim_start))
                .is_some_and(|after| after.starts_with(')'));
            receiver && sole_argument
        })
}

/// Identifier of the call/index whose opening delimiter encloses the end of
/// `text`: `URLParam(r, ` -> `URLParam`, `r.PathValue(` -> `PathValue`.
/// String literals are skipped so delimiters inside them (`"a ( b"`) are not
/// mistaken for the enclosing call's delimiters.
fn enclosing_callee<'a>(text: &'a str, spans: &[StringSpan]) -> Option<&'a str> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = bytes.len();
    while i > 0 {
        i -= 1;
        if let Some(span) = spans
            .iter()
            .find(|span| i >= span.content_start.saturating_sub(1) && i <= span.content_end)
        {
            i = span.content_start.saturating_sub(1);
            continue;
        }
        match bytes[i] {
            b')' | b']' | b'}' => depth += 1,
            b'(' | b'[' | b'{' => {
                if depth == 0 {
                    let mut start = i;
                    while start > 0 && bytes[start - 1].is_ascii_whitespace() {
                        start -= 1;
                    }
                    let end = start;
                    while start > 0 && is_ident_byte(bytes[start - 1]) {
                        start -= 1;
                    }
                    return (start < end).then(|| &text[start..end]);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

/// Rule-5 anchor for [`ElementKind::StatusCode`].
///
/// Numeric literals, adapter status symbols and implicit-OK markers are only
/// matched outside string literals, so status text inside ordinary strings
/// (`"404 not found"`, `"StatusCode::NOT_FOUND"`, `"Json("`) never anchors.
///
/// - `200`: explicit numeric literal `200`, an adapter status symbol for 200
///   (e.g. `StatusCode::OK`), or any adapter implicit-OK marker (`Json(`,
///   `self.json(`, `IntoResponse`, ...).
/// - Any other code: explicit numeric literal or an adapter-declared status
///   symbol for that exact code. Implicit-OK markers are never accepted for
///   non-200 codes.
#[must_use]
pub fn status_code_anchor_matches(text: &str, code: u16, rules: &AnchorRules<'_>) -> bool {
    status_code_anchor_matches_in(text, code, rules, AnchorLanguage::Rust)
}

/// Language-aware [`status_code_anchor_matches`].
#[must_use]
pub fn status_code_anchor_matches_in(
    text: &str,
    code: u16,
    rules: &AnchorRules<'_>,
    language: AnchorLanguage,
) -> bool {
    if contains_number_literal(text, code, language) {
        return true;
    }
    for symbol in rules.status_symbols(code) {
        if contains_bounded_token(text, symbol, language) {
            return true;
        }
    }
    if language == AnchorLanguage::Other(Family::Blood) && blood_response_has_status(text, code) {
        return true;
    }
    if code == 200 {
        for marker in rules.implicit_ok_markers() {
            if implicit_ok_marker_applies(marker, language)
                && contains_bounded_token(text, marker, language)
            {
                return true;
            }
        }
    }
    false
}

/// The functions of Blood's `pkg/http` that make a response with one status. The
/// others take the status, so it is in the call.
const BLOOD_RESPONSES: [(&str, &str, u16); 8] = [
    ("ResponseHead", "ok", 200),
    ("ResponseHead", "sse", 200),
    ("Response", "ok", 200),
    ("With", "ok", 200),
    ("With", "created", 201),
    ("Response", "no_content", 204),
    ("Response", "wrong_method", 405),
    ("Response", "wrong_method_json", 405),
];

/// Whether Blood code calls one of [`BLOOD_RESPONSES`] with this status by its
/// full name, as in `http.ResponseHead.ok()`. In Blood `.ok()` alone turns a
/// `Result` into an `Option`.
fn blood_response_has_status(text: &str, code: u16) -> bool {
    let language = AnchorLanguage::Other(Family::Blood);
    let spans = find_string_spans(text, language);
    // The name after the `.` at `at`: where it starts and ends.
    let member = |at: usize| {
        let rest = text[at..].trim_start().strip_prefix('.')?.trim_start();
        let len = rest
            .find(|c| !is_ident_char_in(c, language))
            .unwrap_or(rest.len());
        let start = text.len() - rest.len();
        Some((start, start + len))
    };
    text.match_indices("http").any(|(at, http)| {
        let end = at + http.len();
        if !left_ident_boundary_in(text, at, language)
            || text[..at].trim_end().ends_with('.')
            || occurrence_in_string(&spans, at, end)
        {
            return false;
        }
        let Some((owner_at, owner_end)) = member(end) else {
            return false;
        };
        let Some((name_at, name_end)) = member(owner_end) else {
            return false;
        };
        let (owner, name) = (&text[owner_at..owner_end], &text[name_at..name_end]);
        BLOOD_RESPONSES.contains(&(owner, name, code))
            && opens_blood_call(&text[name_end..])
            // `http.With.ok(body).with_status(202)`, and also
            // `http.With.with_status(http.With.ok(body), 202)`.
            && !(owner == "With" && contains_bounded_token(text, "with_status", language))
    })
}

/// Whether `text` starts with the `(` of a call, after any type arguments.
fn opens_blood_call(text: &str) -> bool {
    let text = text.trim_start();
    let mut depth = 0usize;
    for (at, c) in text.char_indices() {
        match c {
            '<' => depth += 1,
            '>' if depth == 1 => return text[at + 1..].trim_start().starts_with('('),
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 => return c == '(',
            '{' | '}' | ';' | '"' => return false,
            _ => {}
        }
    }
    false
}

/// The bare `return ` statement is Python return-position evidence
/// (FastAPI's default 200 success response); it is not a response-body marker
/// in Rust or JavaScript, where `return` appears in unrelated handlers.
pub const PYTHON_RETURN_MARKER: &str = "return ";

/// Whether an adapter-declared implicit-OK marker applies to `language`.
///
/// Call and shape markers (`Json(`, `res.json(`, `JSONResponse(`, ...) apply in
/// every language; the bare [`PYTHON_RETURN_MARKER`] applies only to Python.
#[must_use]
pub fn implicit_ok_marker_applies(marker: &str, language: AnchorLanguage) -> bool {
    marker != PYTHON_RETURN_MARKER || language == AnchorLanguage::Python
}

/// Rule-5 anchor for [`ElementKind::Security`]: token presence of an auth
/// guard (`require_*`, `authenticate`, `auth_guard`, `check_auth`,
/// `verify_auth`), a `middleware` call, or a `requires_auth` declaration.
///
/// Occurrences inside ordinary string literals are ignored, so log/error
/// messages mentioning `requires_auth` or `authenticate` never anchor.
#[must_use]
pub fn security_anchor_matches(text: &str) -> bool {
    security_anchor_matches_in(text, AnchorLanguage::Rust)
}

/// Language-aware [`security_anchor_matches`].
#[must_use]
pub fn security_anchor_matches_in(text: &str, language: AnchorLanguage) -> bool {
    if contains_bounded_token(text, "requires_auth", language)
        || contains_bounded_token(text, "middleware", language)
        || contains_bounded_token(text, "authenticate", language)
        || contains_bounded_token(text, "auth_guard", language)
        || contains_bounded_token(text, "check_auth", language)
        || contains_bounded_token(text, "verify_auth", language)
    {
        return true;
    }
    if language == AnchorLanguage::JavaScript {
        for token in [
            "authMiddleware",
            "requireAuth",
            "requireLogin",
            "authenticateToken",
            "verifyToken",
            "isAuthenticated",
            "passport",
        ] {
            if contains_bounded_token(text, token, language) {
                return true;
            }
        }
    }
    if language == AnchorLanguage::Go {
        for token in [
            "AuthMiddleware",
            "authMiddleware",
            "RequireAuth",
            "requireAuth",
            "ValidateToken",
            "ParseToken",
            "BearerToken",
            "jwtMiddleware",
            "JWTMiddleware",
        ] {
            if contains_bounded_token(text, token, language) {
                return true;
            }
        }
    }
    if matches!(language, AnchorLanguage::Python | AnchorLanguage::Other(_)) {
        for token in [
            "get_current_user",
            "get_current_active_user",
            "get_current_active_superuser",
            "current_user",
            "OAuth2PasswordBearer",
            "HTTPBearer",
            "HTTPBasic",
            "APIKeyHeader",
            "APIKeyQuery",
            "APIKeyCookie",
            "oauth2_scheme",
        ] {
            if contains_bounded_token(text, token, language) {
                return true;
            }
        }
    }
    let spans = find_string_spans(text, language);
    // Any identifier token starting with `require_` (e.g. `require_write_gate`).
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let is_start = bytes[i].is_ascii_alphabetic()
            || bytes[i] == b'_'
            || (language == AnchorLanguage::JavaScript && bytes[i] == b'$');
        if is_start {
            let start = i;
            while i < bytes.len()
                && (is_ident_byte(bytes[i])
                    || (language == AnchorLanguage::JavaScript && bytes[i] == b'$'))
            {
                i += 1;
            }
            if left_ident_boundary_in(text, start, language)
                && text[start..i].starts_with("require_")
                && !occurrence_in_string(&spans, start, i)
            {
                return true;
            }
        } else {
            i += 1;
        }
    }
    false
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Identifier character predicate for Unicode boundary checks. Non-ASCII
/// non-whitespace characters (combining marks, zero-width joiners, etc.) are
/// treated as identifier characters fail-closed so `cafe\u{0301}id` cannot
/// expose `id` as a boundary match.
fn is_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || (!ch.is_ascii() && !ch.is_whitespace())
}

fn is_ident_char_in(ch: char, language: AnchorLanguage) -> bool {
    is_ident_char(ch) || (language == AnchorLanguage::JavaScript && ch == '$')
}

fn left_ident_boundary(text: &str, idx: usize) -> bool {
    left_ident_boundary_in(text, idx, AnchorLanguage::Rust)
}

fn right_ident_boundary(text: &str, end: usize) -> bool {
    right_ident_boundary_in(text, end, AnchorLanguage::Rust)
}

fn left_ident_boundary_in(text: &str, idx: usize, language: AnchorLanguage) -> bool {
    text[..idx]
        .chars()
        .next_back()
        .is_none_or(|ch| !is_ident_char_in(ch, language))
}

fn right_ident_boundary_in(text: &str, end: usize, language: AnchorLanguage) -> bool {
    text[end..]
        .chars()
        .next()
        .is_none_or(|ch| !is_ident_char_in(ch, language))
}

/// Find the next char-boundary index after `idx` in `text`.
fn next_char_boundary(text: &str, idx: usize) -> usize {
    idx + text[idx..].chars().next().map_or(1, char::len_utf8)
}

/// One quoted string literal found by [`find_string_spans`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StringSpan {
    content_start: usize,
    /// Byte offset of the closing quote, or `text.len()` if unterminated.
    content_end: usize,
    quote: u8,
}

/// Byte index of the `"` closing the double-quoted string whose content starts
/// at `content_start`, or `None` if unterminated. Backslash escapes are
/// honored.
fn closing_double_quote(text: &str, content_start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut j = content_start;
    while j < bytes.len() {
        if bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if bytes[j] == b'"' {
            return Some(j);
        }
        j += 1;
    }
    None
}

/// Byte index of the `'` closing a single-quoted literal on the **same line**
/// as `content_start`, or `None`.
///
/// Language-aware:
///
/// - Python: ordinary single-quoted strings with backslash escapes,
///   closed on the same line, are accepted regardless of content (including
///   `;` or `"`).
/// - Rust: only char literals (`'x'`, `'\n'`, `'\u{..}'`, `'\x7f'`) are
///   accepted. Lifetimes (`'a`, `&'a str`, `<'a>`) and unpaired apostrophes
///   never open a span and never pair with later apostrophes.
fn closing_single_quote_on_line(
    text: &str,
    content_start: usize,
    language: AnchorLanguage,
) -> Option<usize> {
    match language {
        AnchorLanguage::Rust => closing_rust_char_literal(text, content_start),
        AnchorLanguage::Python => closing_python_single_quote_on_line(text, content_start),
        AnchorLanguage::JavaScript => closing_js_single_quote(text, content_start),
        AnchorLanguage::Go => closing_go_rune_literal(text, content_start),
        AnchorLanguage::Other(family) => {
            closed_literal_at(text, content_start - 1, family).map(|(_, after)| after - 1)
        }
    }
}

/// Closing quote index of a Go rune literal whose content starts at
/// `content_start`, or `None` when it is not closed on the same line.
///
/// Go rune escapes include `\n`, `\'`, `\xNN`, `\uNNNN`, `\UNNNNNNNN` and
/// octal `\NNN`; the scanner skips the escape body so an escaped quote is not
/// mistaken for the closer.
fn closing_go_rune_literal(text: &str, content_start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = content_start;
    match *bytes.get(i)? {
        b'\'' | b'\n' | b'\r' => return None,
        b'\\' => {
            i += 1;
            match *bytes.get(i)? {
                b'u' => i += 5,
                b'U' => i += 9,
                b'x' => i += 3,
                b'0'..=b'7' => {
                    i += 1;
                    for _ in 0..2 {
                        if matches!(bytes.get(i), Some(b'0'..=b'7')) {
                            i += 1;
                        }
                    }
                }
                _ => i += 1,
            }
        }
        _ => {
            let ch = text[i..].chars().next()?;
            i += ch.len_utf8();
        }
    }
    (bytes.get(i) == Some(&b'\'')).then_some(i)
}

/// Closing quote for a JavaScript single-quoted literal, which must close on
/// the same line (honoring backslash escapes and line continuations).
fn closing_js_single_quote(text: &str, content_start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut j = content_start;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => {
                if j + 1 >= bytes.len() {
                    return None;
                }
                // Backslash-newline is a legal JS line continuation; keep
                // scanning the following line.
                j += 2;
            }
            b'\n' => return None,
            b'\'' => return Some(j),
            _ => j += 1,
        }
    }
    None
}

fn closing_python_single_quote_on_line(text: &str, content_start: usize) -> Option<usize> {
    closing_python_quote_on_line(text, content_start, b'\'')
}

fn closing_python_quote_on_line(text: &str, content_start: usize, quote: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut j = content_start;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => {
                if j + 1 >= bytes.len() || bytes[j + 1] == b'\n' {
                    return None;
                }
                j += 2;
            }
            b'\n' => return None,
            byte if byte == quote => return Some(j),
            _ => j += 1,
        }
    }
    None
}

/// Parse a Rust char literal whose content starts at `content_start`,
/// returning the closing `'` index. Lifetimes and multi-character content are
/// rejected (fail closed).
fn closing_rust_char_literal(text: &str, content_start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = content_start;
    match *bytes.get(i)? {
        b'\'' | b'\n' => return None,
        b'\\' => {
            i += 1;
            match *bytes.get(i)? {
                b'u' => {
                    i += 1;
                    if bytes.get(i) != Some(&b'{') {
                        return None;
                    }
                    i += 1;
                    while i < bytes.len() && bytes[i] != b'}' {
                        if bytes[i] == b'\n' || bytes[i] == b'\'' {
                            return None;
                        }
                        i += 1;
                    }
                    if bytes.get(i) != Some(&b'}') {
                        return None;
                    }
                    i += 1;
                }
                b'x' => {
                    i += 1;
                    for _ in 0..2 {
                        if !bytes.get(i).is_some_and(u8::is_ascii_hexdigit) {
                            return None;
                        }
                        i += 1;
                    }
                }
                b'\n' => return None,
                _ => {
                    let ch = text[i..].chars().next()?;
                    i += ch.len_utf8();
                }
            }
        }
        _ => {
            let ch = text[i..].chars().next()?;
            if ch == '\n' || ch == '\'' {
                return None;
            }
            i += ch.len_utf8();
        }
    }
    (bytes.get(i) == Some(&b'\'')).then_some(i)
}

/// Closing quote index for the quote at `quote_idx` (`"` or `'`), using the
/// language-aware scanner. For Python, triple-quoted and f-string literals are
/// recognized and the closing delimiter start index is returned.
fn closing_quote_index(text: &str, quote_idx: usize, language: AnchorLanguage) -> Option<usize> {
    let bytes = text.as_bytes();
    let quote = *bytes.get(quote_idx)?;
    if language == AnchorLanguage::JavaScript && (quote == b'"' || quote == b'\'') {
        let content_start = quote_idx + 1;
        let close = if quote == b'"' {
            closing_js_double_quote(text, content_start)
        } else {
            closing_js_single_quote(text, content_start)
        };
        return close;
    }
    if language == AnchorLanguage::Python && (quote == b'"' || quote == b'\'') {
        let start = PythonStringStart {
            quote_idx,
            quote,
            triple: bytes.get(quote_idx + 1) == Some(&quote)
                && bytes.get(quote_idx + 2) == Some(&quote),
            is_f: false,
        };
        let (_, content_end, after_end) = scan_python_string_literal(text, start);
        return (content_end < bytes.len() && after_end > quote_idx).then_some(content_end);
    }
    match quote {
        b'"' => closing_double_quote(text, quote_idx + 1),
        b'\'' => closing_single_quote_on_line(text, quote_idx + 1, language),
        _ => None,
    }
}

/// Detected Python string literal start (optional prefix + opening quote).
#[derive(Debug, Clone, Copy)]
struct PythonStringStart {
    quote_idx: usize,
    quote: u8,
    triple: bool,
    is_f: bool,
}

/// Detect a Python string literal starting at `idx` (at an optional prefix or
/// at the opening quote). Prefixes: `r`/`u`/`b`/`f`/`br`/`rb`/`fr`/`rf`
/// (case-insensitive) at an identifier token boundary.
fn python_string_start_at(text: &str, idx: usize) -> Option<PythonStringStart> {
    let bytes = text.as_bytes();
    let first = *bytes.get(idx)?;
    let (prefix_len, is_f) = if first == b'"' || first == b'\'' {
        (0, false)
    } else {
        if !left_ident_boundary(text, idx) {
            return None;
        }
        let lower1 = first.to_ascii_lowercase();
        let lower2 = bytes.get(idx + 1).map(|b| b.to_ascii_lowercase());
        let mut found = None;
        if let Some(second) = lower2
            && matches!(
                (lower1, second),
                (b'b', b'r') | (b'r', b'b') | (b'f', b'r') | (b'r', b'f')
            )
            && matches!(bytes.get(idx + 2), Some(b'"' | b'\''))
        {
            found = Some((2, lower1 == b'f' || second == b'f'));
        }
        if found.is_none()
            && matches!(lower1, b'r' | b'u' | b'b' | b'f')
            && matches!(bytes.get(idx + 1), Some(b'"' | b'\''))
        {
            found = Some((1, lower1 == b'f'));
        }
        found?
    };
    let quote_idx = idx + prefix_len;
    let quote = *bytes.get(quote_idx)?;
    let triple =
        bytes.get(quote_idx + 1) == Some(&quote) && bytes.get(quote_idx + 2) == Some(&quote);
    Some(PythonStringStart {
        quote_idx,
        quote,
        triple,
        is_f,
    })
}

/// Scan a Python string literal, returning `(content_start, content_end,
/// after_end)`. Unterminated literals fail closed by extending to text end.
fn scan_python_string_literal(text: &str, start: PythonStringStart) -> (usize, usize, usize) {
    let bytes = text.as_bytes();
    if start.triple {
        let content_start = start.quote_idx + 3;
        let close = if start.is_f {
            find_python_triple_fstring_close(text, content_start, start.quote)
        } else {
            find_python_triple_close_in_text(text, content_start, start.quote)
        };
        match close {
            Some((content_end, after_end)) => (content_start, content_end, after_end),
            None => (content_start, bytes.len(), bytes.len()),
        }
    } else {
        let content_start = start.quote_idx + 1;
        let close = if start.is_f {
            find_python_fstring_close(text, content_start, start.quote)
        } else {
            find_python_quote_close_in_text(text, content_start, start.quote)
        };
        match close {
            Some((content_end, after_end)) => (content_start, content_end, after_end),
            None => (content_start, bytes.len(), bytes.len()),
        }
    }
}

/// Closing quote of a non-triple Python string, honoring backslash escapes
/// (including backslash-newline continuations).
fn find_python_quote_close_in_text(
    text: &str,
    content_start: usize,
    quote: u8,
) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut j = content_start;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => {
                if j + 1 >= bytes.len() {
                    return None;
                }
                j += 2;
            }
            b'\n' => return None,
            byte if byte == quote => return Some((j, j + 1)),
            _ => j += 1,
        }
    }
    None
}

/// Closing triple quote of a Python triple-quoted string (which may span
/// lines), honoring backslash escapes.
fn find_python_triple_close_in_text(
    text: &str,
    content_start: usize,
    quote: u8,
) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut j = content_start;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => {
                if j + 1 >= bytes.len() {
                    return None;
                }
                j += 2;
            }
            byte if byte == quote => {
                if bytes.get(j + 1) == Some(&quote) && bytes.get(j + 2) == Some(&quote) {
                    return Some((j, j + 3));
                }
                j += 1;
            }
            _ => j += 1,
        }
    }
    None
}

/// Closing quote of a Python f-string, skipping `{...}` expression regions
/// (including nested quotes and balanced braces) before pairing the outer
/// quote. Handles PEP 701 nested same-quote strings such as
/// `f"{d["field_x"]}"`.
fn find_python_fstring_close(
    text: &str,
    content_start: usize,
    quote: u8,
) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut j = content_start;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => {
                if j + 1 >= bytes.len() {
                    return None;
                }
                j += 2;
            }
            b'\n' => return None,
            b'{' => {
                if bytes.get(j + 1) == Some(&b'{') {
                    j += 2;
                    continue;
                }
                j = scan_python_fstring_expr(text, j + 1, false)?;
            }
            b'}' => {
                if bytes.get(j + 1) == Some(&b'}') {
                    j += 2;
                } else {
                    j += 1;
                }
            }
            byte if byte == quote => return Some((j, j + 1)),
            _ => j += 1,
        }
    }
    None
}

/// Closing triple quote of a triple-quoted Python f-string, skipping `{...}`
/// expression regions (which may contain nested triple-quoted strings and
/// newlines) until the matching outer triple close.
fn find_python_triple_fstring_close(
    text: &str,
    content_start: usize,
    quote: u8,
) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut j = content_start;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => {
                if j + 1 >= bytes.len() {
                    return None;
                }
                j += 2;
            }
            b'{' => {
                if bytes.get(j + 1) == Some(&b'{') {
                    j += 2;
                    continue;
                }
                j = scan_python_fstring_expr(text, j + 1, true)?;
            }
            b'}' => {
                if bytes.get(j + 1) == Some(&b'}') {
                    j += 2;
                } else {
                    j += 1;
                }
            }
            byte if byte == quote => {
                if bytes.get(j + 1) == Some(&quote) && bytes.get(j + 2) == Some(&quote) {
                    return Some((j, j + 3));
                }
                j += 1;
            }
            _ => j += 1,
        }
    }
    None
}

/// Scan a Python f-string expression region starting just after `{`; returns
/// the index just after the matching `}`.
fn scan_python_fstring_expr(text: &str, start: usize, allow_newlines: bool) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 1usize;
    let mut j = start;
    while j < bytes.len() {
        match bytes[j] {
            b'{' => {
                depth += 1;
                j += 1;
            }
            b'}' => {
                depth = depth.checked_sub(1)?;
                j += 1;
                if depth == 0 {
                    return Some(j);
                }
            }
            b'\\' => {
                if j + 1 >= bytes.len() {
                    return None;
                }
                j += 2;
            }
            b'\n' => {
                if !allow_newlines {
                    return None;
                }
                j += 1;
            }
            quote @ (b'"' | b'\'') => {
                let nested = PythonStringStart {
                    quote_idx: j,
                    quote,
                    triple: bytes.get(j + 1) == Some(&quote) && bytes.get(j + 2) == Some(&quote),
                    is_f: false,
                };
                let (_, _, after_end) = scan_python_string_literal(text, nested);
                if after_end <= j {
                    return None;
                }
                j = after_end;
            }
            _ => j += 1,
        }
    }
    None
}

/// Detect a Rust raw string prefix (`r"..."`, `r#"..."#`, `br"..."`) starting
/// at `idx`, returning `(content_start, hash_count)`.
fn rust_raw_string_prefix(text: &str, idx: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut i = idx;
    if matches!(bytes.get(i), Some(b'b' | b'c')) {
        i += 1;
    }
    if bytes.get(i) != Some(&b'r') {
        return None;
    }
    i += 1;
    let mut hashes = 0;
    while bytes.get(i) == Some(&b'#') {
        hashes += 1;
        i += 1;
    }
    if bytes.get(i) == Some(&b'"') {
        Some((i + 1, hashes))
    } else {
        None
    }
}

/// Find the closing delimiter of a Rust raw string, returning
/// `(content_end, after_end)`.
fn find_raw_string_close(
    text: &str,
    content_start: usize,
    hashes: usize,
) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut j = content_start;
    while j < bytes.len() {
        if bytes[j] == b'"' {
            let mut k = 0;
            while k < hashes && bytes.get(j + 1 + k) == Some(&b'#') {
                k += 1;
            }
            if k == hashes {
                return Some((j, j + 1 + hashes));
            }
        }
        j += 1;
    }
    None
}

/// The string literal starting at `idx` under `family`'s quote rules, as
/// `(content, after_end)`, or `None` when it never closes on its line.
fn closed_literal_at(text: &str, idx: usize, family: Family) -> Option<(&str, usize)> {
    let span = lexical::string_span_at(family, text, idx)?;
    (text.as_bytes().get(span.content_end) == Some(&span.quote)).then(|| {
        (
            &text[span.content_start..span.content_end],
            span.content_end + 1,
        )
    })
}

/// Parse a string literal starting at `idx` (including Rust raw strings and
/// Python prefixes/triple/f-strings), returning `(content, after_end)`.
fn string_literal_at(text: &str, idx: usize, language: AnchorLanguage) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    if let AnchorLanguage::Other(family) = language {
        return closed_literal_at(text, idx, family);
    }
    if language == AnchorLanguage::JavaScript {
        return js_string_literal_at(text, idx);
    }
    if language == AnchorLanguage::Go {
        return go_string_literal_at(text, idx);
    }
    if language == AnchorLanguage::Python {
        let start = python_string_start_at(text, idx)?;
        let (content_start, content_end, after_end) = scan_python_string_literal(text, start);
        if content_end >= bytes.len() {
            return None;
        }
        return Some((&text[content_start..content_end], after_end));
    }
    if let Some((content_start, hashes)) = rust_raw_string_prefix(text, idx) {
        let (content_end, after_end) = find_raw_string_close(text, content_start, hashes)?;
        return Some((&text[content_start..content_end], after_end));
    }
    match bytes.get(idx)? {
        b'"' => {
            let close = closing_double_quote(text, idx + 1)?;
            Some((&text[idx + 1..close], close + 1))
        }
        b'\'' => {
            let close = closing_single_quote_on_line(text, idx + 1, language)?;
            Some((&text[idx + 1..close], close + 1))
        }
        _ => None,
    }
}

/// If a string literal starts at `idx`, return the byte index just after it
/// (unterminated strings mask the rest of the text).
fn skip_string_literal_at(text: &str, idx: usize, language: AnchorLanguage) -> Option<usize> {
    let bytes = text.as_bytes();
    if let AnchorLanguage::Other(family) = language {
        return lexical::string_span_at(family, text, idx)
            .map(|span| (span.content_end + 1).min(text.len()));
    }
    if language == AnchorLanguage::JavaScript {
        return js_skip_literal_at(text, idx);
    }
    if language == AnchorLanguage::Go {
        return skip_go_literal_at(text, idx);
    }
    if language == AnchorLanguage::Python {
        let start = python_string_start_at(text, idx)?;
        let (_, _, after_end) = scan_python_string_literal(text, start);
        return Some(after_end);
    }
    if let Some((content_start, hashes)) = rust_raw_string_prefix(text, idx) {
        return Some(
            find_raw_string_close(text, content_start, hashes)
                .map_or(text.len(), |(_, after_end)| after_end),
        );
    }
    match bytes.get(idx)? {
        b'"' => Some(closing_double_quote(text, idx + 1).map_or(text.len(), |close| close + 1)),
        b'\'' => closing_single_quote_on_line(text, idx + 1, language).map(|close| close + 1),
        _ => None,
    }
}

/// Language-aware string scanner: finds double-quoted strings (and Rust raw
/// strings) plus language-specific single-quoted literals. For Python,
/// prefixed, triple-quoted, and f-string literals (with nested expression
/// quotes) are masked as one span. Unterminated strings extend to the end of
/// the span (fail closed). Rust lifetimes are never string spans.
fn find_string_spans(text: &str, language: AnchorLanguage) -> Vec<StringSpan> {
    let mut spans = scan_string_spans(text, language);
    // The scanners step over a closing quote that an unterminated literal does
    // not have, and may stop inside a character.
    for span in &mut spans {
        while !text.is_char_boundary(span.content_end) {
            span.content_end += 1;
        }
    }
    spans
}

fn scan_string_spans(text: &str, language: AnchorLanguage) -> Vec<StringSpan> {
    if let AnchorLanguage::Other(family) = language {
        return lexical::string_spans(family, text)
            .into_iter()
            .map(|span| StringSpan {
                content_start: span.content_start,
                content_end: span.content_end,
                quote: span.quote,
            })
            .collect();
    }
    if language == AnchorLanguage::Go {
        return lex_go(text)
            .strings
            .into_iter()
            .map(|span| StringSpan {
                content_start: span.content_start,
                content_end: span.content_end,
                quote: span.quote,
            })
            .collect();
    }
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0;
    let mut js_tracker = JsLexTracker::new();
    while i < bytes.len() {
        if language == AnchorLanguage::JavaScript {
            match bytes[i] {
                b'"' | b'\'' => {
                    let content_start = i + 1;
                    let close = if bytes[i] == b'"' {
                        closing_js_double_quote(text, content_start)
                    } else {
                        closing_js_single_quote(text, content_start)
                    };
                    match close {
                        Some(content_end) => {
                            spans.push(StringSpan {
                                content_start,
                                content_end,
                                quote: bytes[i],
                            });
                            js_tracker.on_literal();
                            i = content_end + 1;
                        }
                        None => {
                            spans.push(StringSpan {
                                content_start,
                                content_end: bytes.len(),
                                quote: bytes[i],
                            });
                            break;
                        }
                    }
                }
                b'`' => {
                    let (content_end, after_end) = scan_js_template_span(text, i);
                    spans.push(StringSpan {
                        content_start: i + 1,
                        content_end,
                        quote: b'`',
                    });
                    js_tracker.on_literal();
                    if after_end >= bytes.len() {
                        break;
                    }
                    i = after_end;
                }
                b'/' if bytes.get(i + 1) == Some(&b'/') => {
                    while i < bytes.len() && bytes[i] != b'\n' {
                        i += 1;
                    }
                }
                b'/' if bytes.get(i + 1) == Some(&b'*') => {
                    i += 2;
                    while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                        i += 1;
                    }
                    i = (i + 2).min(bytes.len());
                }
                b'/' if js_tracker.regex_allowed() => {
                    if let Some(after_end) = scan_js_regex_literal(text, i) {
                        spans.push(StringSpan {
                            content_start: i + 1,
                            content_end: after_end,
                            quote: 0,
                        });
                        js_tracker.on_literal();
                        i = after_end;
                    } else {
                        i = js_tracker.consume_token(text, i);
                    }
                }
                _ => i = js_tracker.consume_token(text, i),
            }
            continue;
        }
        if language == AnchorLanguage::Python {
            if let Some(start) = python_string_start_at(text, i) {
                let (content_start, content_end, after_end) =
                    scan_python_string_literal(text, start);
                spans.push(StringSpan {
                    content_start,
                    content_end,
                    quote: start.quote,
                });
                if after_end >= bytes.len() {
                    break;
                }
                i = after_end;
                continue;
            }
            i = next_char_boundary(text, i);
            continue;
        }
        if let Some((content_start, hashes)) = rust_raw_string_prefix(text, i) {
            match find_raw_string_close(text, content_start, hashes) {
                Some((content_end, after_end)) => {
                    spans.push(StringSpan {
                        content_start,
                        content_end,
                        quote: b'"',
                    });
                    i = after_end;
                }
                None => {
                    spans.push(StringSpan {
                        content_start,
                        content_end: bytes.len(),
                        quote: b'"',
                    });
                    break;
                }
            }
            continue;
        }
        match bytes[i] {
            b'"' => {
                let content_start = i + 1;
                match closing_double_quote(text, content_start) {
                    Some(content_end) => {
                        spans.push(StringSpan {
                            content_start,
                            content_end,
                            quote: b'"',
                        });
                        i = content_end + 1;
                    }
                    None => {
                        spans.push(StringSpan {
                            content_start,
                            content_end: bytes.len(),
                            quote: b'"',
                        });
                        break;
                    }
                }
            }
            b'\'' => {
                let content_start = i + 1;
                if let Some(content_end) =
                    closing_single_quote_on_line(text, content_start, language)
                {
                    spans.push(StringSpan {
                        content_start,
                        content_end,
                        quote: b'\'',
                    });
                    i = content_end + 1;
                } else {
                    // Unpaired apostrophe or Rust lifetime: ordinary char.
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    spans
}

// ---------------------------------------------------------------------------
// JavaScript / TypeScript lexical helpers and Express operation anchors
// ---------------------------------------------------------------------------

fn is_js_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

fn is_js_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

/// Closing `"` of a JavaScript double-quoted literal; unescaped newlines fail
/// closed (`None`), backslash-newline line continuations are honored.
fn closing_js_double_quote(text: &str, content_start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut j = content_start;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => {
                if j + 1 >= bytes.len() {
                    return None;
                }
                j += 2;
            }
            b'\n' => return None,
            b'"' => return Some(j),
            _ => j += 1,
        }
    }
    None
}

/// Scan a JavaScript template literal starting at the opening backtick,
/// returning `(content_end, after_end, dynamic)` where `dynamic` is true when
/// an unescaped `${` interpolation was seen. Unterminated templates extend to
/// the end of the text (fail closed).
fn scan_js_template_inner(text: &str, start: usize) -> (usize, usize, bool) {
    let bytes = text.as_bytes();
    let mut i = start;
    let mut dynamic = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if i + 1 < bytes.len() {
                    i += 2;
                } else {
                    i = bytes.len();
                }
            }
            b'`' => return (i, i + 1, dynamic),
            b'$' if bytes.get(i + 1) == Some(&b'{') => {
                dynamic = true;
                i = skip_js_template_expr(text, i + 2);
            }
            _ => i += 1,
        }
    }
    (bytes.len(), bytes.len(), dynamic)
}

fn scan_js_template_span(text: &str, backtick_idx: usize) -> (usize, usize) {
    let (content_end, after_end, _) = scan_js_template_inner(text, backtick_idx + 1);
    (content_end, after_end)
}

/// Skip a `${ ... }` template expression starting just after `{`; returns the
/// index after the matching `}` (or end of text fail-closed).
fn skip_js_template_expr(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 1usize;
    let mut tracker = JsLexTracker::new();
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' => {
                if let Some(close) = closing_js_single_quote(text, i + 1) {
                    tracker.on_literal();
                    i = close + 1;
                } else {
                    tracker.on_operator();
                    i += 1;
                }
            }
            b'"' => {
                if let Some(close) = closing_js_double_quote(text, i + 1) {
                    tracker.on_literal();
                    i = close + 1;
                } else {
                    tracker.on_operator();
                    i += 1;
                }
            }
            b'`' => {
                let (_, after_end) = scan_js_template_span(text, i);
                tracker.on_literal();
                i = after_end.max(i + 1);
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b'/' if tracker.regex_allowed() => {
                if let Some(after_end) = scan_js_regex_literal(text, i) {
                    tracker.on_literal();
                    i = after_end;
                } else {
                    i = tracker.consume_token(text, i);
                }
            }
            b'{' => {
                depth += 1;
                i = tracker.consume_token(text, i);
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                i += 1;
                if depth == 0 {
                    return i;
                }
                tracker.on_close_brace();
            }
            _ => i = tracker.consume_token(text, i),
        }
    }
    bytes.len()
}

/// Consume a recognizable JavaScript regex literal starting at `/`, returning
/// the index after its closing `/flags`, or `None` if it is not closed on the
/// same line (fail closed).
fn scan_js_regex_literal(text: &str, slash_idx: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(slash_idx) != Some(&b'/') {
        return None;
    }
    let mut i = slash_idx + 1;
    let mut in_class = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if i + 1 >= bytes.len() || bytes[i + 1] == b'\n' {
                    return None;
                }
                i += 2;
            }
            b'\n' | b'\r' => return None,
            b'[' if !in_class => {
                in_class = true;
                i += 1;
            }
            b']' if in_class => {
                in_class = false;
                i += 1;
            }
            b'/' if !in_class => {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    i += 1;
                }
                return Some(i);
            }
            _ => i += 1,
        }
    }
    None
}

/// Parse a JavaScript string/template literal at `idx`, returning
/// `(content, after_end)`. Template literals with `${}` interpolation return
/// `None` (dynamic, not a static path); unterminated literals return `None`.
fn js_string_literal_at(text: &str, idx: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    match bytes.get(idx)? {
        b'"' => {
            let close = closing_js_double_quote(text, idx + 1)?;
            Some((&text[idx + 1..close], close + 1))
        }
        b'\'' => {
            let close = closing_js_single_quote(text, idx + 1)?;
            Some((&text[idx + 1..close], close + 1))
        }
        b'`' => {
            let (content_end, after_end, dynamic) = scan_js_template_inner(text, idx + 1);
            if dynamic || content_end >= bytes.len() || after_end <= content_end {
                return None;
            }
            Some((&text[idx + 1..content_end], after_end))
        }
        _ => None,
    }
}

/// Skip a JS string or template literal at `idx`, returning the index after
/// it (unterminated backticks consume the rest fail-closed). Regex literals
/// are handled by callers with a [`JsLexTracker`] because `/` may also be a
/// division operator.
fn js_skip_literal_at(text: &str, idx: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    match bytes.get(idx)? {
        b'"' => closing_js_double_quote(text, idx + 1).map(|close| close + 1),
        b'\'' => closing_js_single_quote(text, idx + 1).map(|close| close + 1),
        b'`' => {
            let (_, after_end) = scan_js_template_span(text, idx);
            Some(after_end.max(idx + 1))
        }
        _ => None,
    }
}

/// Strip `//` and `/* ... */` comments from JavaScript source outside string,
/// template, and regex literals, replacing them with spaces and preserving
/// every byte offset and newline.
fn js_strip_comments_preserve_len(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut tracker = JsLexTracker::new();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' | b'`' => {
                if let Some(after_end) = js_skip_literal_at(source, i) {
                    tracker.on_literal();
                    i = after_end.max(i + 1);
                } else {
                    tracker.on_operator();
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    if bytes[i] != b'\r' {
                        out[i] = b' ';
                    }
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let start = i;
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                let end = if i + 1 < bytes.len() {
                    i + 2
                } else {
                    bytes.len()
                };
                for byte in &mut out[start..end] {
                    if *byte != b'\n' && *byte != b'\r' {
                        *byte = b' ';
                    }
                }
                i = end;
            }
            b'/' if tracker.regex_allowed() => {
                if let Some(after_end) = scan_js_regex_literal(source, i) {
                    tracker.on_literal();
                    i = after_end.max(i + 1);
                } else {
                    i = tracker.consume_token(source, i);
                }
            }
            _ => i = tracker.consume_token(source, i),
        }
    }
    String::from_utf8(out).expect("comment masking preserves UTF-8")
}

/// Byte index after the `)` matching `(` at `open_idx` in Go source, skipping
/// comments and string/rune literals.
fn go_matching_paren(text: &str, open_idx: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_idx) != Some(&b'(') {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                continue;
            }
            _ => {}
        }
        if let Some(after) = skip_go_literal_at(text, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'(' => depth += 1,
            b')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Byte index after the `)` matching `(` at `open_idx` for JS operation
/// declarations.
fn js_matching_paren(text: &str, open_idx: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_idx) != Some(&b'(') {
        return None;
    }
    let mut tracker = JsLexTracker::new();
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' | b'`' => {
                if let Some(after) = js_skip_literal_at(text, i) {
                    tracker.on_literal();
                    i = after.max(i + 1);
                } else {
                    i = tracker.consume_token(text, i);
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                continue;
            }
            b'/' if tracker.regex_allowed() => {
                if let Some(after) = scan_js_regex_literal(text, i) {
                    tracker.on_literal();
                    i = after.max(i + 1);
                } else {
                    i = tracker.consume_token(text, i);
                }
                continue;
            }
            _ => {}
        }
        match bytes[i] {
            b'(' => depth += 1,
            b')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i = tracker.consume_token(text, i);
    }
    None
}
fn skip_js_ws(text: &str, mut idx: usize) -> usize {
    let bytes = text.as_bytes();
    while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    idx
}

/// Split the top-level comma-separated arguments of a JS call whose `(` is at
/// `open_idx` and matching `)` is at `close_idx`.
fn js_call_arg_ranges(text: &str, open_idx: usize, close_idx: usize) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut start = open_idx + 1;
    let mut i = open_idx + 1;
    let mut tracker = JsLexTracker::new();
    tracker.on_open_paren();
    while i < close_idx {
        match bytes[i] {
            b'"' | b'\'' | b'`' => {
                if let Some(after) = js_skip_literal_at(text, i) {
                    tracker.on_literal();
                    i = after.max(i + 1);
                } else {
                    i = tracker.consume_token(text, i);
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                continue;
            }
            b'/' if tracker.regex_allowed() => {
                if let Some(after) = scan_js_regex_literal(text, i) {
                    tracker.on_literal();
                    i = after.max(i + 1);
                } else {
                    i = tracker.consume_token(text, i);
                }
                continue;
            }
            _ => {}
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                ranges.push((start, i));
                start = i + 1;
            }
            _ => {}
        }
        i = tracker.consume_token(text, i);
    }
    ranges.push((start, close_idx));
    ranges
}
fn trim_js_range(text: &str, start: usize, end: usize) -> (usize, usize) {
    let bytes = text.as_bytes();
    let mut s = start.min(bytes.len());
    let mut e = end.min(bytes.len());
    while s < e && bytes[s].is_ascii_whitespace() {
        s += 1;
    }
    while e > s && bytes[e - 1].is_ascii_whitespace() {
        e -= 1;
    }
    (s, e)
}

/// Whether a declared route path anchors the expected operation path. Exact
/// match wins; because Express mounts a router's local declaration under a
/// mount prefix, an expected path may also end with the declaration path on a
/// path-segment boundary (for example `/api/x` anchored by `.get('/x', ...)`).
/// A local root declaration `/` only anchors the root or a path with a
/// trailing slash.
fn express_path_matches(expected: &str, declared: &str) -> bool {
    let expected_trimmed = if expected.len() > 1 {
        expected.trim_end_matches('/')
    } else {
        expected
    };
    let declared_trimmed = if declared.len() > 1 {
        declared.trim_end_matches('/')
    } else {
        declared
    };
    if expected_trimmed == declared_trimmed {
        return true;
    }
    if declared == "/" || declared.is_empty() {
        return expected.ends_with('/');
    }
    declared.starts_with('/') && expected_trimmed.ends_with(declared_trimmed)
}

fn express_method_name_matches(declared: &str, expected: &str) -> bool {
    declared == "all" || declared.eq_ignore_ascii_case(expected)
}

/// Whether `text` (comment-stripped) contains a FastAPI route decorator
/// (`@app.get("/x")`, `@router.post(...)`, `@router.api_route("/x",
/// methods=[...])`) with the expected method and path.
///
/// Decorator paths are matched exactly or as a non-root suffix of `path`, so a
/// router mounted under a prefix (`include_router(router, prefix="/api")`)
/// anchors on its local decorator path. Only `@` at the start of a line counts
/// (a real decorator), and string literals are skipped by the Python scanner.
fn fastapi_operation_anchor_matches(text: &str, method: &str, path: &str) -> bool {
    if method.is_empty() || path.is_empty() {
        return false;
    }
    let spans = find_string_spans(text, AnchorLanguage::Python);
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'@' || occurrence_in_string(&spans, i, i + 1) {
            i = next_char_boundary(text, i);
            continue;
        }
        let line_start = text[..i].rfind('\n').map_or(0, |pos| pos + 1);
        if !text[line_start..i].trim().is_empty() {
            i = next_char_boundary(text, i);
            continue;
        }
        let callee_start = i + 1;
        let mut p = callee_start;
        // Advance by whole characters: a non-ASCII identifier character
        // (for example `@ràuter.get`) is multi-byte, and slicing at one of its
        // inner bytes would panic.
        for (offset, ch) in text[callee_start..].char_indices() {
            if is_ident_char_in(ch, AnchorLanguage::Python) || ch == '.' {
                p = callee_start + offset + ch.len_utf8();
            } else {
                break;
            }
        }
        let callee = text[callee_start..p].trim();
        if callee.is_empty() || !callee.contains('.') {
            i = next_char_boundary(text, i);
            continue;
        }
        let open = skip_py_ws(text, p);
        if bytes.get(open) != Some(&b'(') {
            i = next_char_boundary(text, i);
            continue;
        }
        let Some(close) = matching_paren(text, open, AnchorLanguage::Python) else {
            break;
        };
        let last = callee.rsplit('.').next().unwrap_or(callee);
        let method_matches = if last.eq_ignore_ascii_case(method) {
            true
        } else if last == "api_route" {
            fastapi_api_route_methods(text, open, close)
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(method))
        } else {
            false
        };
        if method_matches
            && let Some((start, end)) = fastapi_path_argument(text, open, close)
            && let Some((declared, after)) = string_literal_at(text, start, AnchorLanguage::Python)
            && after == end
            && fastapi_path_matches(
                path,
                declared,
                python_string_start_at(text, start).is_some_and(|literal| literal.is_f),
            )
        {
            return true;
        }
        i = close + 1;
    }
    false
}

fn skip_py_ws(text: &str, mut pos: usize) -> usize {
    let bytes = text.as_bytes();
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    pos
}

/// Top-level comma-separated argument ranges between `open` and `close`.
fn fastapi_call_args(text: &str, open: usize, close: usize) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut start = open + 1;
    let mut i = open + 1;
    while i < close {
        if bytes[i] == b'\'' || bytes[i] == b'"' {
            match string_literal_at(text, i, AnchorLanguage::Python) {
                Some((_, after)) => {
                    i = after;
                    continue;
                }
                None => {
                    i += 1;
                    continue;
                }
            }
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                ranges.push((start, i));
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    ranges.push((start, close));
    ranges
}

/// The range of the decorator's `path` argument: the first positional
/// argument, or `path=...`.
fn fastapi_path_argument(text: &str, open: usize, close: usize) -> Option<(usize, usize)> {
    for (start, end) in fastapi_call_args(text, open, close) {
        let trimmed_start = skip_py_ws(text, start);
        let trimmed_end = trim_end_ws(text, trimmed_start, end);
        if trimmed_start >= trimmed_end {
            continue;
        }
        let arg = &text[trimmed_start..trimmed_end];
        if arg.starts_with("path") && arg["path".len()..].trim_start().starts_with('=') {
            let eq = trimmed_start + arg.find('=')?;
            let value_start = skip_py_ws(text, eq + 1);
            return Some((value_start, trimmed_end));
        }
        // A label after an argument without one cannot name the path.
        if arg.starts_with(['"', '\'']) || !arg.contains('=') {
            return Some((trimmed_start, trimmed_end));
        }
    }
    None
}

fn trim_end_ws(text: &str, start: usize, mut end: usize) -> usize {
    let bytes = text.as_bytes();
    while end > start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    end
}

/// HTTP methods listed in an `api_route(..., methods=[...])` decorator.
fn fastapi_api_route_methods(text: &str, open: usize, close: usize) -> Vec<String> {
    let mut out = Vec::new();
    for (start, end) in fastapi_call_args(text, open, close) {
        let start = skip_py_ws(text, start);
        let end = trim_end_ws(text, start, end);
        let arg = &text[start..end];
        let Some(rest) = arg.strip_prefix("methods") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let bracket = skip_py_ws(rest, 0);
        let Some(rest) = rest[bracket..].strip_prefix('[') else {
            continue;
        };
        for entry in rest.split(',') {
            let entry = entry.trim().trim_end_matches(']').trim();
            if let Some((value, after)) = string_literal_at(
                entry,
                entry.find(['\'', '"']).unwrap_or(0),
                AnchorLanguage::Python,
            ) && after <= entry.len()
            {
                out.push(value.to_owned());
            }
        }
    }
    out
}

/// Whether a decorator path anchors the emitted (possibly prefixed) path.
fn fastapi_path_matches(expected: &str, declared: &str, is_fstring: bool) -> bool {
    let expected_trimmed = trim_trailing_slash(expected);
    let declared_trimmed = trim_trailing_slash(declared);
    if expected_trimmed == declared_trimmed {
        return true;
    }
    if declared.is_empty() {
        return !expected_trimmed.is_empty();
    }
    if declared == "/" {
        return expected.ends_with('/') || expected_trimmed.is_empty();
    }
    if expected_trimmed.ends_with(declared_trimmed) {
        let cut = expected_trimmed.len() - declared_trimmed.len();
        if cut == 0
            || declared_trimmed.starts_with('/')
            || expected_trimmed.as_bytes().get(cut - 1) == Some(&b'/')
        {
            return true;
        }
    }
    let expected_norm = normalize_path_template(expected).path;
    let declared_norm = normalize_path_template(declared).path;
    if expected_norm == declared_norm
        || (!declared_norm.is_empty() && expected_norm.ends_with(&declared_norm))
    {
        return true;
    }
    is_fstring && fastapi_fstring_path_matches(expected, declared)
}

/// Whether `expected` matches a decorator path spelled as an f-string.
///
/// The citation gate sees only the decorator source, not the constants the
/// f-string interpolates, so each `{...}` interpolation is a wildcard while
/// every literal fragment must still match in order: a leading fragment is a
/// prefix, a trailing fragment a suffix, and middle fragments appear in
/// sequence. `{{`/`}}` are literal braces. A declaration with no non-empty
/// literal fragment (`f"{path}"`) carries no path evidence and never matches.
fn fastapi_fstring_path_matches(expected: &str, declared: &str) -> bool {
    let Some(fragments) = fastapi_fstring_fragments(declared) else {
        return false;
    };
    if fragments.len() == 1 {
        // No interpolation: the f-string is a plain literal path.
        return expected.trim_end_matches('/') == fragments[0].trim_end_matches('/');
    }
    let last = fragments.len() - 1;
    let mut position = 0usize;
    for (idx, fragment) in fragments.iter().enumerate() {
        if fragment.is_empty() {
            continue;
        }
        if idx == 0 {
            if !expected.starts_with(fragment.as_str()) {
                return false;
            }
            position = fragment.len();
        } else if idx == last {
            if !expected[position..].ends_with(fragment.as_str()) {
                return false;
            }
        } else {
            let Some(offset) = expected[position..].find(fragment.as_str()) else {
                return false;
            };
            position += offset + fragment.len();
        }
    }
    true
}

/// Literal fragments of an f-string path between its interpolations.
fn fastapi_fstring_fragments(declared: &str) -> Option<Vec<String>> {
    let bytes = declared.as_bytes();
    let mut fragments = vec![String::new()];
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'{' if bytes.get(i + 1) == Some(&b'{') => {
                fragments.last_mut()?.push('{');
                i += 2;
            }
            b'}' if bytes.get(i + 1) == Some(&b'}') => {
                fragments.last_mut()?.push('}');
                i += 2;
            }
            b'{' => {
                let close = fastapi_fstring_expr_end(declared, i + 1)?;
                fragments.push(String::new());
                i = close + 1;
            }
            b'}' => return None,
            _ => {
                let ch = declared[i..].chars().next()?;
                fragments.last_mut()?.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    (!fragments.iter().all(String::is_empty)).then_some(fragments)
}

/// Offset of the `}` closing an f-string interpolation, skipping nested
/// brackets and Python string literals.
fn fastapi_fstring_expr_end(content: &str, start: usize) -> Option<usize> {
    let bytes = content.as_bytes();
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' | b'"' => {
                let (_, after) = string_literal_at(content, i, AnchorLanguage::Python)?;
                i = after;
            }
            b'(' | b'[' | b'{' => {
                depth += 1;
                i += 1;
            }
            b')' | b']' => {
                depth = depth.checked_sub(1)?;
                i += 1;
            }
            b'}' => {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

fn trim_trailing_slash(path: &str) -> &str {
    if path.len() > 1 {
        path.trim_end_matches('/')
    } else {
        path
    }
}

/// Whether `text` (comment-stripped) contains an Express route declaration
/// with the expected method and path in the same call chain.
fn express_operation_anchor_matches(text: &str, method: &str, path: &str) -> bool {
    if method.is_empty() || path.is_empty() {
        return false;
    }
    let spans = find_string_spans(text, AnchorLanguage::JavaScript);
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'.' || occurrence_in_string(&spans, i, i + 1) {
            i = next_char_boundary(text, i);
            continue;
        }
        let ident_start = skip_js_ws(text, i + 1);
        if ident_start >= bytes.len() || !is_js_ident_start(bytes[ident_start]) {
            i += 1;
            continue;
        }
        let mut ident_end = ident_start + 1;
        while ident_end < bytes.len() && is_js_ident_byte(bytes[ident_end]) {
            ident_end += 1;
        }
        let ident = &text[ident_start..ident_end];
        let open = skip_js_ws(text, ident_end);
        if bytes.get(open) != Some(&b'(') {
            i = ident_end;
            continue;
        }
        let close = js_matching_paren(text, open);
        let scan_end = close.unwrap_or(text.len());
        if matches!(
            ident,
            "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "all"
        ) {
            let args = js_call_arg_ranges(text, open, scan_end);
            if let Some((start, end)) = args.first().copied() {
                let (start, end) = trim_js_range(text, start, end);
                let terminator = skip_js_ws(text, end);
                let has_terminator = bytes
                    .get(terminator)
                    .is_some_and(|byte| matches!(*byte, b',' | b')'));
                if let Some((declared, after)) =
                    string_literal_at(text, start, AnchorLanguage::JavaScript)
                    && after == end
                    && (close.is_some() || has_terminator)
                    && express_method_name_matches(ident, method)
                    && express_path_matches(path, declared)
                {
                    return true;
                }
            }
            i = close.map_or(text.len(), |close| close + 1);
            continue;
        }
        let Some(close) = close else {
            i = ident_end;
            continue;
        };
        if ident == "route" {
            let args = js_call_arg_ranges(text, open, close);
            let route_path = args.first().copied().and_then(|(start, end)| {
                let (start, end) = trim_js_range(text, start, end);
                string_literal_at(text, start, AnchorLanguage::JavaScript)
                    .filter(|(_, after)| *after == end)
                    .map(|(declared, _)| declared)
            });
            let mut chain_end = close + 1;
            if let Some(declared) = route_path
                && express_path_matches(path, declared)
            {
                let mut k = skip_js_ws(text, close + 1);
                while bytes.get(k) == Some(&b'.') {
                    let m_start = skip_js_ws(text, k + 1);
                    if m_start >= bytes.len() || !is_js_ident_start(bytes[m_start]) {
                        break;
                    }
                    let mut m_end = m_start + 1;
                    while m_end < bytes.len() && is_js_ident_byte(bytes[m_end]) {
                        m_end += 1;
                    }
                    let m_name = &text[m_start..m_end];
                    let m_open = skip_js_ws(text, m_end);
                    if bytes.get(m_open) != Some(&b'(') {
                        break;
                    }
                    if matches!(
                        m_name,
                        "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "all"
                    ) && express_method_name_matches(m_name, method)
                    {
                        return true;
                    }
                    let Some(m_close) = js_matching_paren(text, m_open) else {
                        break;
                    };
                    chain_end = m_close + 1;
                    k = skip_js_ws(text, m_close + 1);
                }
            }
            i = chain_end;
            continue;
        }
        i = close + 1;
    }
    false
}

// ---------------------------------------------------------------------------
// Go lexical helpers and net/http / chi operation anchors
// ---------------------------------------------------------------------------

/// Comment-stripped span text for Go anchor checks, with continuation lines of
/// multi-line raw strings blanked (over-masking is deliberate and fail-closed).
fn go_anchor_text(full_text: &str, start: u32, end: u32) -> String {
    let lexed = lex_go(full_text);
    let raw_lines: Vec<&str> = lexed.no_comments.split('\n').collect();
    let first = (start as usize).saturating_sub(1);
    let last = (end as usize).min(raw_lines.len());
    if first >= last {
        return String::new();
    }
    let mut line_starts = Vec::with_capacity(raw_lines.len());
    let mut offset = 0usize;
    for line in &raw_lines {
        line_starts.push(offset);
        offset += line.len() + 1;
    }
    let continuation_lines: Vec<bool> = (first..last)
        .map(|line_idx| {
            let line_start = *line_starts.get(line_idx).unwrap_or(&usize::MAX);
            lexed
                .strings
                .iter()
                .any(|span| span.content_start < line_start && line_start <= span.content_end)
        })
        .collect();
    let mut lines: Vec<&str> = raw_lines[first..last]
        .iter()
        .map(|line| line.trim_end_matches('\r').trim_end())
        .collect();
    for (idx, continuation) in continuation_lines.iter().enumerate() {
        if *continuation && idx < lines.len() {
            lines[idx] = "";
        }
    }
    lines.join("\n")
}

/// Top-level comma-separated argument ranges of a Go call.
fn go_call_arg_ranges(text: &str, open_idx: usize, close_idx: usize) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut start = open_idx + 1;
    let mut i = open_idx + 1;
    while i < close_idx {
        if let Some(after) = skip_go_literal_at(text, i) {
            i = after.max(i + 1);
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                ranges.push((start, i));
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    ranges.push((start, close_idx));
    ranges
}

fn trim_go_range(text: &str, start: usize, end: usize) -> (usize, usize) {
    let bytes = text.as_bytes();
    let mut s = start.min(bytes.len());
    let mut e = end.min(bytes.len());
    while s < e && bytes[s].is_ascii_whitespace() {
        s += 1;
    }
    while e > s && bytes[e - 1].is_ascii_whitespace() {
        e -= 1;
    }
    (s, e)
}

/// Parse a net/http pattern argument into `(method, path)`.
///
/// Go 1.22 patterns are `"METHOD /path"` or `"/path"`; the method is optional
/// and a pattern without one matches every method. A pattern that names a host
/// (`"example.com/x"`) is returned with no method and a non-`/` path so the
/// caller can exclude it.
fn go_pattern_method_and_path(pattern: &str) -> (Option<&str>, &str) {
    let trimmed = pattern.trim();
    if trimmed.starts_with('/') {
        return (None, trimmed);
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let first = parts.next().unwrap_or("");
    let rest = parts.next().unwrap_or("").trim();
    if is_known_http_method(first) && rest.starts_with('/') {
        (Some(first), rest)
    } else {
        (None, trimmed)
    }
}

fn is_known_http_method(token: &str) -> bool {
    matches!(
        token.to_ascii_uppercase().as_str(),
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS" | "CONNECT" | "TRACE"
    )
}

/// Whether a declared Go route path anchors the expected (possibly
/// mount-prefixed) operation path.
fn go_path_matches(expected: &str, declared: &str) -> bool {
    let expected_trimmed = trim_trailing_slash(expected);
    let declared_trimmed = trim_trailing_slash(declared);
    if expected_trimmed == declared_trimmed {
        return true;
    }
    if declared == "/" || declared.is_empty() {
        return expected.ends_with('/') || expected_trimmed.is_empty();
    }
    if declared.starts_with('/') && expected_trimmed.ends_with(declared_trimmed) {
        return true;
    }
    let expected_norm = normalize_path_template(expected).path;
    let declared_norm = normalize_path_template(declared).path;
    expected_norm == declared_norm
        || (!declared_norm.is_empty() && expected_norm.ends_with(&declared_norm))
}

/// Whether `text` (comment-stripped) contains a net/http or chi route
/// registration for the expected method and path.
///
/// Recognized registrations, each checked as one balanced call so a path from
/// one call can never combine with a method from another:
///
/// - `mux.HandleFunc("GET /x", h)`, `mux.Handle("GET /x", h)` (method optional
///   in the pattern; a method-less pattern matches every method);
/// - `http.HandleFunc("/x", h)` and `http.Handle("/x", h)`;
/// - chi `r.Get("/x", h)` / `r.Post` / ... / `r.Options`, `r.Handle("/x", h)`,
///   `r.HandleFunc`, and `r.Method("GET", "/x", h)`.
///
/// `r.Route`, `r.Mount`, and `r.Group` are prefix declarations, not operations;
/// an inner registration anchors the full mounted path by suffix.
fn go_operation_anchor_matches(text: &str, method: &str, path: &str) -> bool {
    if method.is_empty() || path.is_empty() {
        return false;
    }
    let lexed = lex_go(text);
    let spans: Vec<StringSpan> = lexed
        .strings
        .iter()
        .map(|span| StringSpan {
            content_start: span.content_start,
            content_end: span.content_end,
            quote: span.quote,
        })
        .collect();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'.' || occurrence_in_string(&spans, i, i + 1) {
            i += 1;
            continue;
        }
        let name_start = skip_go_ws(text, i + 1);
        if name_start >= bytes.len() || !is_go_ident_start(bytes[name_start]) {
            i += 1;
            continue;
        }
        let mut name_end = name_start + 1;
        while name_end < bytes.len() && is_go_ident_byte(bytes[name_end]) {
            name_end += 1;
        }
        let name = &text[name_start..name_end];
        let open = skip_go_ws(text, name_end);
        if bytes.get(open) != Some(&b'(') {
            i = name_end;
            continue;
        }
        let Some(close) = go_matching_paren(text, open) else {
            i = name_end;
            continue;
        };
        if go_registration_matches(text, name, open, close, method, path) {
            return true;
        }
        // Prefix declarations (Route/Mount/Group) contain the registrations
        // they scope, so keep scanning inside their arguments.
        i = if matches!(
            name.to_ascii_lowercase().as_str(),
            "route" | "mount" | "group"
        ) {
            open + 1
        } else {
            close + 1
        };
    }
    false
}

fn skip_go_ws(text: &str, mut idx: usize) -> usize {
    let bytes = text.as_bytes();
    while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    idx
}

fn is_go_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_go_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Check one `.Name(...)` Go call against the expected operation.
fn go_registration_matches(
    text: &str,
    name: &str,
    open: usize,
    close: usize,
    method: &str,
    path: &str,
) -> bool {
    let lower = name.to_ascii_lowercase();
    let chi_method = matches!(
        lower.as_str(),
        "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "connect" | "trace"
    );
    let args = go_call_arg_ranges(text, open, close);
    if chi_method {
        let Some((start, end)) = args.first().copied() else {
            return false;
        };
        let (start, end) = trim_go_range(text, start, end);
        return lower.eq_ignore_ascii_case(method)
            && go_pattern_argument_matches(text, start, end, path);
    }
    match lower.as_str() {
        "handle" | "handlefunc" => {
            let Some((start, end)) = args.first().copied() else {
                return false;
            };
            let (start, end) = trim_go_range(text, start, end);
            if let Some((pattern, after)) = string_literal_at(text, start, AnchorLanguage::Go)
                && after == end
            {
                let (declared_method, declared_path) = go_pattern_method_and_path(pattern);
                let method_matches =
                    declared_method.is_none_or(|declared| declared.eq_ignore_ascii_case(method));
                return method_matches && go_path_matches(path, declared_path);
            }
            // A constant concatenation: the full pattern must be consistent
            // with the claimed operation (method prefix included).
            let full = format!("{} {}", method.to_ascii_uppercase(), path);
            go_pattern_argument_matches(text, start, end, &full)
        }
        "method" | "methodfunc" => {
            if args.len() < 2 {
                return false;
            }
            let (m_start, m_end) = trim_go_range(text, args[0].0, args[0].1);
            let (p_start, p_end) = trim_go_range(text, args[1].0, args[1].1);
            let Some((declared_method, m_after)) =
                string_literal_at(text, m_start, AnchorLanguage::Go)
            else {
                return false;
            };
            m_after == m_end
                && declared_method.eq_ignore_ascii_case(method)
                && go_pattern_argument_matches(text, p_start, p_end, path)
        }
        _ => false,
    }
}

/// One operand of a Go string-concatenation pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GoPatternSegment<'a> {
    /// A string literal chunk visible in the source.
    Literal(&'a str),
    /// An identifier/selector operand (a constant whose value is not in the
    /// citation snippet).
    Wildcard,
}

/// Split a Go pattern argument into concatenation segments. `None` (fail
/// closed) when an operand is neither a string literal nor a plain
/// identifier/selector chain such as `pathSignInCode` or `pkg.Route`.
fn go_pattern_segments<'a>(
    text: &'a str,
    start: usize,
    end: usize,
) -> Option<Vec<GoPatternSegment<'a>>> {
    let mut segments = Vec::new();
    let mut depth = 0usize;
    let mut item = start;
    let bytes = text.as_bytes();
    let mut i = start;
    while i <= end {
        let split =
            i == end || (depth == 0 && bytes[i] == b'+' && !occurrence_in_string_spans(text, i));
        if split {
            let (s, e) = trim_go_range(text, item, i);
            if s >= e {
                return None;
            }
            if let Some((literal, after)) = string_literal_at(text, s, AnchorLanguage::Go)
                && after == e
            {
                segments.push(GoPatternSegment::Literal(literal));
            } else if is_go_const_operand(text, s, e) {
                segments.push(GoPatternSegment::Wildcard);
            } else {
                return None;
            }
            item = i + 1;
        } else {
            match bytes[i] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        i += 1;
    }
    Some(segments)
}

/// `ident` or `ident.ident` (no call, no indexing): a constant operand.
fn is_go_const_operand(text: &str, start: usize, end: usize) -> bool {
    let bytes = text.as_bytes();
    let mut i = start;
    loop {
        if i >= end || !is_go_ident_start(bytes[i]) {
            return false;
        }
        while i < end && is_go_ident_byte(bytes[i]) {
            i += 1;
        }
        if i == end {
            return true;
        }
        if bytes[i] != b'.' {
            return false;
        }
        i += 1;
    }
}

/// A `+` at `idx` inside a string literal does not split the expression.
fn occurrence_in_string_spans(text: &str, idx: usize) -> bool {
    let spans = find_string_spans(text, AnchorLanguage::Go);
    spans
        .iter()
        .any(|span| idx >= span.content_start && idx < span.content_end)
}

/// Whether a pattern argument (literal or constant-concatenation) is
/// consistent with `expected`: literal chunks must appear in order with the
/// first anchored at the start (unless preceded by a wildcard) and the last
/// at the end; wildcards stand for constants not visible in the snippet.
fn go_pattern_argument_matches(text: &str, start: usize, end: usize, expected: &str) -> bool {
    if let Some((declared, after)) = string_literal_at(text, start, AnchorLanguage::Go)
        && after == end
    {
        return go_path_matches(expected, declared);
    }
    let Some(segments) = go_pattern_segments(text, start, end) else {
        return false;
    };
    go_segments_match(&segments, expected)
}

fn go_segments_match(segments: &[GoPatternSegment<'_>], expected: &str) -> bool {
    let mut pos = 0usize;
    let mut wildcard_since_literal = false;
    let mut last_was_wildcard = false;
    let method_end = go_expected_method_end(expected);
    for (index, segment) in segments.iter().enumerate() {
        let last = index + 1 == segments.len();
        match segment {
            GoPatternSegment::Wildcard => {
                wildcard_since_literal = true;
                last_was_wildcard = true;
            }
            GoPatternSegment::Literal(literal) => {
                last_was_wildcard = false;
                if literal.is_empty() {
                    continue;
                }
                if expected[pos..].starts_with(literal) {
                    pos += literal.len();
                } else if wildcard_since_literal {
                    // A gap is only justified by a preceding opaque operand.
                    let Some(at) = find_go_literal(expected, literal, pos) else {
                        return false;
                    };
                    pos = at + literal.len();
                } else if pos == 0
                    && !starts_with_http_method(literal)
                    && let Some(method_end) = method_end
                    && expected[method_end..].starts_with(literal)
                {
                    // Method-prefixed `Handle` form: the pattern is method-less
                    // but the operation carries `METHOD /path`.
                    pos = method_end + literal.len();
                } else {
                    return false;
                }
                wildcard_since_literal = false;
                if last && pos != expected.len() {
                    return false;
                }
            }
        }
    }
    last_was_wildcard || pos == expected.len()
}

/// Offset just past a leading HTTP method token in `expected` (`GET /x` -> 4).
fn go_expected_method_end(expected: &str) -> Option<usize> {
    let token_end = expected.find(char::is_whitespace)?;
    if !is_known_http_method(&expected[..token_end]) {
        return None;
    }
    Some(skip_go_ws(expected, token_end))
}

/// Whether a literal chunk itself starts with an HTTP method token.
fn starts_with_http_method(text: &str) -> bool {
    let trimmed = text.trim_start();
    let Some(token_end) = trimmed.find(char::is_whitespace) else {
        return false;
    };
    is_known_http_method(&trimmed[..token_end])
}

/// First occurrence of `literal` at or after `from`, with a path boundary.
fn find_go_literal(expected: &str, literal: &str, from: usize) -> Option<usize> {
    let bytes = expected.as_bytes();
    let mut search = from;
    while let Some(rel) = expected[search..].find(literal) {
        let at = search + rel;
        let boundary = at == 0 || literal.starts_with('/') || bytes[at - 1] == b'/';
        if boundary {
            return Some(at);
        }
        search = at + 1;
    }
    None
}

fn occurrence_in_string(spans: &[StringSpan], idx: usize, end: usize) -> bool {
    spans
        .iter()
        .any(|span| idx < span.content_end && end > span.content_start)
}

/// `\b<ident>\b`-style match over Unicode identifier characters outside string
/// literals.
fn contains_identifier_outside_strings(
    text: &str,
    ident: &str,
    spans: &[StringSpan],
    language: AnchorLanguage,
) -> bool {
    if ident.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(rel) = text[start..].find(ident) {
        let idx = start + rel;
        let end = idx + ident.len();
        if !occurrence_in_string(spans, idx, end)
            && left_ident_boundary_in(text, idx, language)
            && right_ident_boundary_in(text, end, language)
        {
            return true;
        }
        start = next_char_boundary(text, idx);
        if start >= text.len() {
            break;
        }
    }
    false
}

/// Explicit quoted key string: `"<name>"` or `'<name>'` in key position
/// (closing quote followed by optional whitespace then `:`).
fn contains_quoted_key(text: &str, name: &str, spans: &[StringSpan]) -> bool {
    if name.is_empty() {
        return false;
    }
    let bytes = text.as_bytes();
    spans.iter().any(|span| {
        if bytes.get(span.content_end).copied() != Some(span.quote) {
            return false;
        }
        if &text[span.content_start..span.content_end] != name {
            return false;
        }
        let mut i = span.content_end + 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        bytes.get(i) == Some(&b':')
    })
}

/// Byte ranges of preserved `#[serde(...)]` / `#![serde(...)]` attributes.
fn serde_attribute_regions(text: &str) -> Vec<(usize, usize)> {
    let mut regions = Vec::new();
    let mut search = 0;
    while search < text.len() {
        let next = [
            text[search..].find("#[serde(").map(|r| search + r),
            text[search..].find("#![serde(").map(|r| search + r),
        ]
        .into_iter()
        .flatten()
        .min();
        let Some(start) = next else {
            break;
        };
        let open = start + text[start..].find('(').expect("serde prefix has '('");
        if let Some(close) = matching_paren(text, open, AnchorLanguage::Rust) {
            let mut end = close + 1;
            if text.as_bytes().get(end) == Some(&b']') {
                end += 1;
            }
            regions.push((start, end));
            search = end;
        } else {
            search = open + 1;
        }
    }
    regions
}

/// Wire name of a property declared in a preserved `serde` attribute:
/// `rename = "<name>"`, `tag = "<name>"` or `content = "<name>"` within
/// `#[serde(...)]` / `#![serde(...)]`.
fn contains_serde_wire_name(text: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    serde_attribute_regions(text)
        .into_iter()
        .any(|(start, end)| serde_region_has_wire_name(&text[start..end], name))
}

fn serde_region_has_wire_name(region: &str, name: &str) -> bool {
    let bytes = region.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        // Skip string literals wholesale so text inside `alias = "rename = ..."`
        // can never be tokenized as a wire-name key.
        if byte == b'"' || byte == b'\'' {
            let Some(close) = closing_quote_index(region, i, AnchorLanguage::Rust) else {
                i += 1;
                continue;
            };
            i = close + 1;
            continue;
        }
        if is_ident_byte(byte) {
            let start = i;
            while i < bytes.len() && is_ident_byte(bytes[i]) {
                i += 1;
            }
            if matches!(&region[start..i], "rename" | "tag" | "content") {
                let mut j = i;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if bytes.get(j) == Some(&b'=') {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if let Some(close) = closing_quote_index(region, j, AnchorLanguage::Rust)
                        && &region[j + 1..close] == name
                    {
                        return true;
                    }
                }
            }
            continue;
        }
        i += 1;
    }
    false
}

/// Go struct-tag wire name: `json:"<name>"` or `json:"<name>,omitempty"`
/// inside a raw-string struct tag (the Go analogue of a serde rename).
///
/// The tag value is a string *value*, not a quoted key, so the generic
/// quoted-key rule never accepts it; this rule mirrors the Go adapter's
/// `parse_json_tag` (name is the part before the first comma). Only tags in
/// struct-field position count: a raw string that is the operand of an
/// assignment, call argument, or statement (`var s = ...`, `return ...`) is
/// not a field tag, so it never anchors a property name.
fn contains_go_json_tag_wire_name(text: &str, name: &str, spans: &[StringSpan]) -> bool {
    if name.is_empty() {
        return false;
    }
    spans.iter().any(|span| {
        if span.quote != b'`' {
            return false;
        }
        if !go_struct_tag_position(text, span.content_start.saturating_sub(1)) {
            return false;
        }
        let tag = &text[span.content_start..span.content_end];
        let mut search = 0usize;
        while let Some(rel) = tag[search..].find("json:\"") {
            let start = search + rel + "json:\"".len();
            let rest = &tag[start..];
            let bytes = rest.as_bytes();
            let mut end = 0usize;
            while end < bytes.len() {
                if bytes[end] == b'\\' {
                    end += 2;
                    continue;
                }
                if bytes[end] == b'"' {
                    break;
                }
                end += 1;
            }
            let value = &rest[..end.min(rest.len())];
            if value.split(',').next().unwrap_or("") == name {
                return true;
            }
            search = start + end.min(rest.len());
            if search >= tag.len() {
                break;
            }
        }
        false
    })
}

/// Whether the raw string opening at `open` sits in struct-tag position: the
/// trailing token of its line, with a declaration-shaped prefix (no
/// assignment, argument, or statement keyword before it).
fn go_struct_tag_position(text: &str, open: usize) -> bool {
    let line_start = text[..open].rfind('\n').map_or(0, |at| at + 1);
    let prefix = text[line_start..open].trim();
    let trimmed = prefix.as_bytes();
    if trimmed.is_empty() {
        return false;
    }
    if matches!(
        trimmed[trimmed.len() - 1],
        b'=' | b'(' | b',' | b'+' | b'[' | b'{' | b':'
    ) || prefix.ends_with(":=")
    {
        return false;
    }
    ![
        "var", "const", "return", "func", "if", "for", "switch", "case",
    ]
    .iter()
    .any(|keyword| {
        prefix == *keyword
            || prefix
                .strip_prefix(keyword)
                .is_some_and(|rest| rest.starts_with(char::is_whitespace))
    })
}

/// Pydantic field alias wire name: `alias="<name>"` (or `alias = '<name>'`)
/// as a keyword argument of a `Field`/`Query`/`Path`/`Header`/`Cookie`/
/// `Body`/`Form`/`File` call (the Python analogue of a serde rename).
///
/// The value accepts the same static literal forms the adapter's
/// `element_static_value` accepts: single/double-quoted literals, implicit
/// adjacent-literal concatenation, raw prefixes (`r"..."`), and
/// triple-quoted literals. F-strings and non-literal expressions never
/// anchor.
fn contains_python_alias_wire_name(text: &str, name: &str, spans: &[StringSpan]) -> bool {
    if name.is_empty() {
        return false;
    }
    let bytes = text.as_bytes();
    let mut search = 0usize;
    while let Some(rel) = text[search..].find("alias") {
        let idx = search + rel;
        let end = idx + "alias".len();
        search = end;
        // The keyword occurrence must be an identifier outside strings.
        if !left_ident_boundary_in(text, idx, AnchorLanguage::Python)
            || !right_ident_boundary_in(text, end, AnchorLanguage::Python)
            || occurrence_in_string(spans, idx, end)
        {
            continue;
        }
        // Skip whitespace and expect `=` (not `==`).
        let mut j = end;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if bytes.get(j) != Some(&b'=') || bytes.get(j + 1) == Some(&b'=') {
            continue;
        }
        j += 1;
        // Evaluate a whitespace-separated sequence of static string
        // literals (implicit concatenation) and compare the joined value.
        let mut joined = String::new();
        let mut saw_literal = false;
        let mut fstring = false;
        while j < bytes.len() {
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let Some(start) = python_string_start_at(text, j) else {
                break;
            };
            if start.is_f {
                fstring = true;
                break;
            }
            let (content_start, content_end, after) = scan_python_string_literal(text, start);
            joined.push_str(&text[content_start..content_end]);
            saw_literal = true;
            j = after;
        }
        if !fstring
            && saw_literal
            && joined == name
            // ... and the enclosing call must be a Pydantic field call.
            && enclosing_callee(&text[..idx], spans).is_some_and(|callee| {
                matches!(
                    callee.rsplit('.').next().unwrap_or(callee),
                    "Field" | "Query" | "Path" | "Header" | "Cookie" | "Body" | "Form" | "File"
                )
            })
        {
            return true;
        }
    }
    false
}

/// Bounded token presence outside string literals: if the token starts (ends)
/// with an identifier char, the adjacent character must not be a Unicode
/// identifier char. Markers/symbols that begin or end with punctuation are
/// matched on their literal bytes. Occurrences inside string literals are
/// ignored.
fn contains_bounded_token(text: &str, token: &str, language: AnchorLanguage) -> bool {
    if token.is_empty() {
        return false;
    }
    let spans = find_string_spans(text, language);
    let token_bytes = token.as_bytes();
    let check_left = token
        .chars()
        .next()
        .is_some_and(|ch| is_ident_char_in(ch, language));
    let check_right = token
        .chars()
        .next_back()
        .is_some_and(|ch| is_ident_char_in(ch, language));
    let mut start = 0;
    while let Some(rel) = text[start..].find(token) {
        let idx = start + rel;
        let end = idx + token_bytes.len();
        let left_ok = !check_left || left_ident_boundary_in(text, idx, language);
        let right_ok = !check_right || right_ident_boundary_in(text, end, language);
        if left_ok && right_ok && !occurrence_in_string(&spans, idx, end) {
            return true;
        }
        start = next_char_boundary(text, idx);
        if start >= text.len() {
            break;
        }
    }
    false
}

/// True when `text[end..]` continues a method token with call/turbofish syntax:
/// optional whitespace then `(` or `::<`.
fn has_method_call_syntax(text: &str, end: usize) -> bool {
    let bytes = text.as_bytes();
    let mut i = end;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    bytes.get(i) == Some(&b'(') || text[i..].starts_with("::<")
}

/// Explicit numeric literal match outside string literals, with identifier
/// boundaries and optional Rust integer suffix (e.g. `200u16`).
fn contains_number_literal(text: &str, number: u16, language: AnchorLanguage) -> bool {
    let spans = find_string_spans(text, language);
    let needle = number.to_string();
    let needle_bytes = needle.as_bytes();
    let suffixes = ["u8", "u16", "u32", "u64", "usize", "i32", "i64"];
    let mut start = 0;
    while let Some(rel) = text[start..].find(&needle) {
        let idx = start + rel;
        let end = idx + needle_bytes.len();
        let left_ok = left_ident_boundary_in(text, idx, language);
        let right_ok = if right_ident_boundary_in(text, end, language) {
            true
        } else {
            let rest = &text[end..];
            suffixes.iter().any(|suffix| {
                rest.starts_with(suffix)
                    && right_ident_boundary_in(text, end + suffix.len(), language)
            })
        };
        if left_ok && right_ok && !occurrence_in_string(&spans, idx, end) {
            return true;
        }
        start = next_char_boundary(text, idx);
        if start >= text.len() {
            break;
        }
    }
    false
}

/// Errors returned while constructing a [`CitationReader`].
#[derive(Debug)]
pub enum CitationError {
    /// `repo_root` could not be canonicalized (missing or unreadable).
    RepoRootInvalid {
        path: PathBuf,
        source: std::io::Error,
    },
    /// The canonicalized `repo_root` is not a directory.
    RepoRootNotDirectory { path: PathBuf },
}

impl fmt::Display for CitationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RepoRootInvalid { path, .. } => {
                write!(f, "repo root is missing or unreadable: {}", path.display())
            }
            Self::RepoRootNotDirectory { path } => {
                write!(f, "repo root is not a directory: {}", path.display())
            }
        }
    }
}

impl std::error::Error for CitationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::RepoRootInvalid { source, .. } => Some(source),
            Self::RepoRootNotDirectory { .. } => None,
        }
    }
}

/// Concrete failure detail for one citation-gate rule, so the caller can log
/// the exact [`DropReason`] context required by blueprint §5.
///
/// The variants are ordered like the checks in
/// `core::citation::verify_element`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CitationFailure {
    /// The cited path is absolute (rule 1).
    AbsolutePath { cited: String },
    /// The cited path contains a `..` component (rule 1).
    ParentTraversal { cited: String },
    /// The cited path resolves through a symlink outside the repo root
    /// (rule 1).
    EscapingSymlink { cited: String, resolved: PathBuf },
    /// The cited path exists but is not a regular file (rule 1).
    NotARegularFile { resolved: PathBuf },
    /// The cited file does not exist, or a path component is missing or a
    /// symlink dangles (rule 1).
    FileMissing { cited: String },
    /// The cited file is repo-confined but could not be read (permissions).
    /// Fails closed at the `file_exists` stage so `drop_reason()` and the
    /// core gate agree on [`DropReason::FileMissing`].
    UnreadableFile { resolved: PathBuf, kind: ErrorKind },
    /// `1 <= start_line <= end_line <= total_lines` does not hold (rule 2).
    RangeInvalid {
        start_line: u32,
        end_line: u32,
        total_lines: usize,
    },
    /// `end_line - start_line` exceeds [`MAX_SPAN_LINE_DIFF`] (rule 2).
    SpanTooWide {
        start_line: u32,
        end_line: u32,
        diff: u32,
    },
    /// The snippet does not match the normalized span text (rule 3).
    SnippetMismatch { start_line: u32, end_line: u32 },
    /// The comment-stripped span does not contain the expected anchor
    /// (rule 5). The concrete expected-anchor detail is owned by the
    /// element-aware anchor layer.
    AnchorMismatch,
}

impl CitationFailure {
    /// The core [`DropReason`] this failure maps to.
    #[must_use]
    pub const fn drop_reason(&self) -> DropReason {
        match self {
            Self::AbsolutePath { .. }
            | Self::ParentTraversal { .. }
            | Self::EscapingSymlink { .. }
            | Self::NotARegularFile { .. }
            | Self::FileMissing { .. }
            | Self::UnreadableFile { .. } => DropReason::FileMissing,
            Self::RangeInvalid { .. } => DropReason::RangeInvalid,
            Self::SpanTooWide { .. } => DropReason::SpanTooWide,
            Self::SnippetMismatch { .. } => DropReason::SnippetMismatch,
            Self::AnchorMismatch => DropReason::AnchorMismatch,
        }
    }
}

impl fmt::Display for CitationFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AbsolutePath { cited } => write!(f, "cited path is absolute: {cited}"),
            Self::ParentTraversal { cited } => {
                write!(f, "cited path escapes the repo root via '..': {cited}")
            }
            Self::EscapingSymlink { cited, resolved } => write!(
                f,
                "cited path '{cited}' resolves outside the repo root: {}",
                resolved.display()
            ),
            Self::NotARegularFile { resolved } => {
                write!(
                    f,
                    "cited path is not a regular file: {}",
                    resolved.display()
                )
            }
            Self::FileMissing { cited } => write!(f, "cited file does not exist: {cited}"),
            Self::UnreadableFile { resolved, kind } => write!(
                f,
                "cited file could not be read ({kind}): {}",
                resolved.display()
            ),
            Self::RangeInvalid {
                start_line,
                end_line,
                total_lines,
            } => write!(
                f,
                "invalid line range {start_line}..={end_line} for a file with {total_lines} lines"
            ),
            Self::SpanTooWide {
                start_line,
                end_line,
                diff,
            } => write!(
                f,
                "cited span {start_line}..={end_line} exceeds the anti-gaming cap \
                 (end_line - start_line = {diff} > {MAX_SPAN_LINE_DIFF})"
            ),
            Self::SnippetMismatch {
                start_line,
                end_line,
            } => write!(
                f,
                "snippet does not match lines {start_line}..={end_line} after normalization"
            ),
            Self::AnchorMismatch => write!(
                f,
                "cited span does not contain the expected element anchor after comment stripping"
            ),
        }
    }
}

/// The outcome of checking one citation: the pure [`CitationFacts`] for the
/// core gate plus the concrete [`CitationFailure`] detail for logging.
///
/// Invariant: `failure` is `None` if and only if every fact holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitationCheck {
    /// Boolean facts consumed by `core::citation::verify_element`.
    pub facts: CitationFacts,
    /// Concrete detail for the first failing rule, if any.
    pub failure: Option<CitationFailure>,
}

impl CitationCheck {
    /// Whether every checked fact holds (including the anchor when
    /// [`CitationReader::verify_citation`] was used).
    #[must_use]
    pub const fn passed(&self) -> bool {
        self.facts.all()
    }

    /// The core [`DropReason`] for this check, or `None` when it passed.
    ///
    /// Derived from the core gate (`core::citation::verify_element`) so the
    /// boolean facts remain the single source of truth. Debug builds also
    /// assert that the [`CitationFailure`] detail maps to the same reason, so
    /// the detail and the core gate cannot drift apart.
    #[must_use]
    pub fn drop_reason(&self) -> Option<DropReason> {
        let derived = match verify_element(SourceKind::LlmDraft, self.facts) {
            VerifyResult::Kept(_) => None,
            VerifyResult::Dropped(reason) => Some(reason),
        };
        debug_assert_eq!(
            derived,
            self.failure.as_ref().map(CitationFailure::drop_reason),
            "failure detail and core gate disagree for {self:?}"
        );
        derived
    }
}

/// Why a declared dependency no longer verifies (issue #103).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DependencyStaleReason {
    /// The dependency file is missing, unreadable, or escapes the repository.
    FileMissing,
    /// The recorded range is malformed or outside the file.
    RangeInvalid,
    /// The recorded declaration text changed or disappeared.
    ContentMismatch,
}

impl DependencyStaleReason {
    /// Stable spelling used in stale/requeue reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FileMissing => "fileMissing",
            Self::RangeInvalid => "rangeInvalid",
            Self::ContentMismatch => "contentMismatch",
        }
    }
}

/// Outcome of re-verifying one declared dependency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencyOutcome {
    /// The recorded file/span still holds the recorded content.
    Unchanged,
    /// The exact recorded content moved within the same file: the dependency
    /// with its updated span.
    Relocated(Dependency),
    /// The dependency changed, disappeared, moved ambiguously, or its file is
    /// gone. `current` is the source text at the recorded range when readable.
    Stale {
        /// Why the dependency is stale.
        reason: DependencyStaleReason,
        /// Current text at the recorded range, when available.
        current: Option<String>,
    },
}

/// One cited file loaded once per reader and reused across citation checks.
#[derive(Debug)]
struct CachedSource {
    resolved: PathBuf,
    content: Vec<u8>,
    normalized: Vec<Vec<u8>>,
    /// The normalized lines under the rules of [`AnchorLanguage::Other`],
    /// scanned once for all citations of the file.
    scanned: OnceLock<Vec<String>>,
    /// [`constraint_source`] of a Rust or Python file.
    constraints: OnceLock<String>,
}

impl CachedSource {
    /// The text that shows an allowed value, a bound or a pattern.
    fn constraint_text(&self, start: u32, end: u32) -> String {
        let language = anchor_language(&self.resolved);
        if !matches!(language, AnchorLanguage::Rust | AnchorLanguage::Python) {
            return self.anchor_text(start, end);
        }
        let source = self
            .constraints
            .get_or_init(|| constraint_source(&String::from_utf8_lossy(&self.content), language));
        source
            .split('\n')
            .skip((start as usize).saturating_sub(1))
            .take((end as usize + 1).saturating_sub(start as usize))
            .map(|line| line.trim_end())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// [`anchor_text_for_span`] for a span that was checked to be in range.
    fn anchor_text(&self, start: u32, end: u32) -> String {
        if let AnchorLanguage::Other(family) = anchor_language(&self.resolved) {
            let scanned = self
                .scanned
                .get_or_init(|| scan_file(family, &self.normalized));
            return join_trimmed(&scanned[(start - 1) as usize..end as usize]);
        }
        let full_text = String::from_utf8_lossy(&self.content);
        anchor_text_for_span(&self.resolved, &full_text, start, end)
    }

    /// Comment-stripped text of the entire file, reusing `scanned` for
    /// [`AnchorLanguage::Other`] files (issue #211).
    fn full_anchor_text(&self) -> String {
        let language = anchor_language(&self.resolved);
        if let AnchorLanguage::Other(family) = language {
            let scanned = self
                .scanned
                .get_or_init(|| scan_file(family, &self.normalized));
            return join_trimmed(scanned);
        }
        let full_text = String::from_utf8_lossy(&self.content);
        strip_comments_in(&full_text, language)
    }
}

/// Reads cited spans from a repository, enforcing citation-gate rules 1–4
/// (repo confinement, line range, span cap, snippet match) and hosting the
/// rule-5 anchor extension point.
///
/// Successful file reads (raw bytes plus normalized lines) are cached per
/// cited path for the lifetime of the reader, so re-verification of many
/// elements in the same file avoids repeated filesystem reads and line
/// normalization.
///
/// # Cache snapshot semantics
///
/// The cache is a per-reader snapshot: after the first successful read of a
/// cited path, later checks through the same reader keep observing those
/// bytes even if the working-tree file changes. Missing or unreadable files
/// are never cached. Cloning a reader copies the current cache entries into an
/// independent cache (later invalidation of one clone does not affect the
/// other). Call [`CitationReader::invalidate`] for one cited path or
/// [`CitationReader::clear_cache`] for all paths when reusing a reader across
/// filesystem changes; a freshly constructed reader starts empty. All cache
/// access is synchronized by a mutex, so a reader can be shared across threads.
#[derive(Debug)]
pub struct CitationReader {
    /// Canonicalized repo root; every cited path must resolve inside it.
    repo_root: PathBuf,
    /// Successful reads keyed by cited path.
    cache: Mutex<BTreeMap<String, Arc<CachedSource>>>,
    /// Resolved Python module constants keyed by cited path. Follows the same
    /// per-reader snapshot semantics as `cache` (cleared by `invalidate` for
    /// the path and by `clear_cache` for all paths).
    python_consts: Mutex<BTreeMap<String, Arc<PythonConstMap>>>,
    /// Cached repo-confined constant/default header bindings keyed by cited
    /// path (issue #211). Cleared on `invalidate` / `clear_cache`.
    header_bindings: Mutex<BTreeMap<String, Arc<param_source::ExtractedBindings>>>,
    /// Number of actual (non-cached) Python const-map resolutions, for tests.
    #[cfg(test)]
    python_const_resolutions: std::sync::atomic::AtomicUsize,
}

impl Clone for CitationReader {
    fn clone(&self) -> Self {
        let cache = self
            .cache
            .lock()
            .map(|entries| entries.clone())
            .unwrap_or_default();
        let python_consts = self
            .python_consts
            .lock()
            .map(|entries| entries.clone())
            .unwrap_or_default();
        let header_bindings = self
            .header_bindings
            .lock()
            .map(|entries| entries.clone())
            .unwrap_or_default();
        Self {
            repo_root: self.repo_root.clone(),
            cache: Mutex::new(cache),
            python_consts: Mutex::new(python_consts),
            header_bindings: Mutex::new(header_bindings),
            #[cfg(test)]
            python_const_resolutions: std::sync::atomic::AtomicUsize::new(
                self.python_const_resolutions
                    .load(std::sync::atomic::Ordering::Relaxed),
            ),
        }
    }
}

impl CitationReader {
    /// Create a reader confined to `repo_root`.
    ///
    /// The root is canonicalized once so symlink-escaping checks compare
    /// canonical paths, even when the root itself sits behind symlinks (as
    /// temp directories often do).
    pub fn new(repo_root: impl AsRef<Path>) -> Result<Self, CitationError> {
        let raw = repo_root.as_ref();
        let canonical = fs::canonicalize(raw).map_err(|source| CitationError::RepoRootInvalid {
            path: raw.to_path_buf(),
            source,
        })?;
        if !canonical.is_dir() {
            return Err(CitationError::RepoRootNotDirectory { path: canonical });
        }
        Ok(Self {
            repo_root: canonical,
            cache: Mutex::new(BTreeMap::new()),
            python_consts: Mutex::new(BTreeMap::new()),
            header_bindings: Mutex::new(BTreeMap::new()),
            #[cfg(test)]
            python_const_resolutions: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// The canonicalized repo root every citation is confined to.
    #[must_use]
    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }

    /// Drop the cached read for one cited repo-relative path, if present.
    ///
    /// The next lookup of `cited` re-confines and re-reads the file from the
    /// working tree. Other cached paths are unaffected. This is a no-op when
    /// the path is not cached or is already missing.
    pub fn invalidate(&self, cited: &str) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.remove(cited);
        }
        if let Ok(mut consts) = self.python_consts.lock() {
            consts.remove(cited);
        }
        // A changed file may supply constants to siblings or child packages.
        if let Ok(mut bindings) = self.header_bindings.lock() {
            bindings.clear();
        }
    }

    /// Drop every cached source read, so subsequent lookups re-read from the
    /// working tree. Thread-safe: concurrent readers synchronize on the cache
    /// mutex. If the mutex was poisoned, this is a no-op and future lookups
    /// fail closed to fresh reads rather than reusing stale cached data.
    pub fn clear_cache(&self) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.clear();
        }
        if let Ok(mut consts) = self.python_consts.lock() {
            consts.clear();
        }
        if let Ok(mut bindings) = self.header_bindings.lock() {
            bindings.clear();
        }
    }

    /// Verify citation-gate rules 1–4 only (crate-internal test helper).
    ///
    /// `facts.anchor_matches` is reported as `true` when rules 1–4 pass
    /// because rule 5 is pending and owned by the element-aware anchor
    /// layer. To prevent callers from feeding these facts straight into
    /// `core::citation::verify_element` and silently keeping an `LlmDraft`
    /// without an anchor check, this method is test-only; real callers must
    /// go through [`Self::verify_citation`].
    #[cfg(test)]
    #[must_use]
    pub(crate) fn verify_facts(&self, citation: &Citation) -> CitationCheck {
        self.check(citation, None, true)
    }

    /// Verify the full citation gate: rules 1–4 plus the rule-5 anchor
    /// predicate over the comment-stripped span text.
    ///
    /// The predicate is only evaluated when rules 1–4 pass; a citation that
    /// already fails confinement, range, span cap or snippet comparison never
    /// reaches the anchor check.
    #[must_use]
    pub fn verify_citation(
        &self,
        citation: &Citation,
        anchor: AnchorPredicate<'_>,
    ) -> CitationCheck {
        let language_anchor = |text: &str, _language: AnchorLanguage| anchor(text);
        self.check(citation, Some(&language_anchor), true)
    }

    /// Verify the citation gate without a source snippet: repository
    /// confinement, line range, span cap, and (when an anchor predicate is
    /// supplied) rule 5 over the comment-stripped span text.
    ///
    /// `evidence.json` intentionally omits citation snippets (the sidecar
    /// contract keeps only `file`/`start_line`/`end_line`), so portable
    /// verification cannot compare source text. The returned
    /// [`CitationCheck::facts`] reports `snippet_matches: true` vacuously:
    /// no snippet was available to contradict. This proves the cited range
    /// exists and the anchor matches, not that the span text is unchanged
    /// since the citation was recorded.
    #[must_use]
    pub fn verify_citation_without_snippet(
        &self,
        citation: &Citation,
        anchor: Option<LanguageAnchorPredicate<'_>>,
    ) -> CitationCheck {
        self.check(citation, anchor, false)
    }

    /// Full-file Python HomeAssistantView operation-anchor fallback: when a
    /// citation span contains the handler definition but not the class URL
    /// (a multi-method view farther apart than the span cap, or a folded
    /// constant URL), verify the path and handler in the enclosing class block
    /// of the same file.
    fn python_operation_anchor_fallback(
        &self,
        citation: &Citation,
        method: &str,
        path: &str,
    ) -> bool {
        if !citation.file.ends_with(".py") {
            return false;
        }
        let Ok(cached) = self.load_source(&citation.file) else {
            return false;
        };
        let full_text = String::from_utf8_lossy(&cached.content);
        let consts = self.python_consts_for(&citation.file, &full_text);
        python_class_operation_anchor_matches(
            &full_text,
            &consts,
            citation.start_line,
            citation.end_line,
            method,
            path,
        )
    }

    /// Resolve (or reuse) the module-level Python constants of one cited file.
    /// Keyed by cited path for the reader's lifetime, mirroring the source
    /// cache snapshot semantics: `invalidate` / `clear_cache` drop entries.
    fn python_consts_for(&self, cited: &str, full_text: &str) -> Arc<PythonConstMap> {
        if let Ok(cache) = self.python_consts.lock()
            && let Some(cached) = cache.get(cited).cloned()
        {
            return cached;
        }
        let map = Arc::new(resolve_python_consts_for_repo(
            &self.repo_root,
            cited,
            full_text,
        ));
        #[cfg(test)]
        self.python_const_resolutions
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut cache) = self.python_consts.lock() {
            cache.insert(cited.to_owned(), Arc::clone(&map));
        }
        map
    }

    #[cfg(test)]
    fn python_const_resolution_count(&self) -> usize {
        self.python_const_resolutions
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Verify an operation citation without a snippet, including the Python
    /// HomeAssistantView full-file class fallback.
    #[must_use]
    pub fn verify_operation_citation_without_snippet(
        &self,
        citation: &Citation,
        method: &str,
        path: &str,
        anchor: Option<LanguageAnchorPredicate<'_>>,
    ) -> CitationCheck {
        let mut check = self.check(citation, anchor, false);
        if check.failure == Some(CitationFailure::AnchorMismatch)
            && self.python_operation_anchor_fallback(citation, method, path)
        {
            check.facts.anchor_matches = true;
            check.failure = None;
        }
        check
    }

    /// Verify one element against the full citation gate (rules 1–5).
    ///
    /// The rule-5 anchor predicate is built from the element's
    /// [`ElementKind`], [`AnchorTarget`] and framework-supplied
    /// [`AnchorRules`], then evaluated over the comment-stripped span text by
    /// [`Self::verify_citation`]. The resulting facts go through the pure core
    /// gate (`core::citation::verify_element`), so every dropped element
    /// carries the exact [`DropReason`] plus the logging fields App/T4.3 needs
    /// (`task_id`, `element_kind`, `pointer`, `drop_reason`, `citation`).
    ///
    /// # Source-kind policy
    ///
    /// - `DeterministicStatic` keeps the core exemption for **structural**
    ///   kinds (blueprint: adapter-discovered static schemas are trusted, so a
    ///   failing anchor keeps `Static` evidence). This is deliberate and
    ///   tested.
    /// - `Description` is **never** exempt: the verified-parent gate applies
    ///   to every source kind, before the core gate. A description whose
    ///   parent failed verification — cited or not, static or drafted — is
    ///   dropped with [`DropReason::AnchorMismatch`] (an earlier rule failure
    ///   such as `FileMissing` keeps its priority).
    /// - An uncited description (the only permitted uncited kind) is kept with
    ///   [`Evidence::Inferred`] under a verified parent and dropped otherwise;
    ///   rules 1–4 are vacuous because there is no citation to check. Any
    ///   other uncited element fails closed with [`DropReason::FileMissing`].
    #[must_use]
    pub fn verify_element_citation(
        &self,
        element: &ElementRequest,
        rules: &AnchorRules<'_>,
    ) -> ElementResult {
        let is_description = element.kind == ElementKind::Description;
        let description_gate_ok = match &element.target {
            AnchorTarget::Description { parent_verified } => description_allowed(*parent_verified),
            // Wrong target shape for a Description fails closed.
            _ => false,
        };

        // Uncited elements: only a gated description may pass without a
        // citation.
        let Some(citation) = element.citation.as_ref() else {
            if is_description {
                let check = CitationCheck {
                    // No citation to verify: rules 1–4 are vacuously true and
                    // only the parent gate decides.
                    facts: CitationFacts {
                        file_exists: true,
                        range_valid: true,
                        span_within_cap: true,
                        snippet_matches: true,
                        anchor_matches: description_gate_ok,
                    },
                    failure: if description_gate_ok {
                        None
                    } else {
                        Some(CitationFailure::AnchorMismatch)
                    },
                };
                return if description_gate_ok {
                    ElementResult::Kept(VerifiedElement {
                        task_id: element.task_id.clone(),
                        element_kind: element.kind,
                        pointer: element.pointer.clone(),
                        citation: None,
                        evidence: Evidence::Inferred,
                        check,
                    })
                } else {
                    ElementResult::Dropped(DroppedElement {
                        task_id: element.task_id.clone(),
                        element_kind: element.kind,
                        pointer: element.pointer.clone(),
                        drop_reason: DropReason::AnchorMismatch,
                        citation: None,
                        check,
                    })
                };
            }
            // Non-description uncited element: fail closed.
            return ElementResult::Dropped(DroppedElement {
                task_id: element.task_id.clone(),
                element_kind: element.kind,
                pointer: element.pointer.clone(),
                drop_reason: DropReason::FileMissing,
                citation: None,
                check: CitationCheck {
                    facts: CitationFacts::default(),
                    failure: Some(CitationFailure::FileMissing {
                        cited: "<uncited>".to_owned(),
                    }),
                },
            });
        };

        let anchor = |text: &str, language: AnchorLanguage| {
            self.matches_target_in(
                citation,
                element.kind,
                &element.target,
                text,
                language,
                rules,
            )
        };
        let mut check = self.check(citation, Some(&anchor), true);
        if check.failure == Some(CitationFailure::AnchorMismatch)
            && element.kind == ElementKind::Operation
            && let AnchorTarget::Operation { method, path } = &element.target
            && self.python_operation_anchor_fallback(citation, method, path)
        {
            check.facts.anchor_matches = true;
            check.failure = None;
        }
        let outcome = if is_description && !description_gate_ok {
            // The Description parent gate is enforced for every source kind,
            // overriding the DeterministicStatic exemption. An earlier rule
            // failure keeps its core priority.
            VerifyResult::Dropped(check.drop_reason().unwrap_or(DropReason::AnchorMismatch))
        } else {
            verify_element(element.source_kind, check.facts)
        };
        match outcome {
            VerifyResult::Kept(evidence) => ElementResult::Kept(VerifiedElement {
                task_id: element.task_id.clone(),
                element_kind: element.kind,
                pointer: element.pointer.clone(),
                citation: Some(citation.clone()),
                evidence,
                check,
            }),
            VerifyResult::Dropped(drop_reason) => ElementResult::Dropped(DroppedElement {
                task_id: element.task_id.clone(),
                element_kind: element.kind,
                pointer: element.pointer.clone(),
                drop_reason,
                citation: Some(citation.clone()),
                check,
            }),
        }
    }

    /// Match comment-stripped `text` (under `language`) against `target`,
    /// applying constraint text extraction and repo-confined constant/default
    /// header bindings for [`AnchorTarget::ApiKey`] (issue #211).
    #[must_use]
    pub fn matches_target_in(
        &self,
        citation: &Citation,
        kind: ElementKind,
        target: &AnchorTarget,
        text: &str,
        language: AnchorLanguage,
        rules: &AnchorRules<'_>,
    ) -> bool {
        let constraint = self.constraint_text(citation, target);
        let text = constraint.as_deref().unwrap_or(text);
        if let (ElementKind::Security, AnchorTarget::ApiKey(header)) = (kind, target)
            && let Some(extra) = self.header_bindings_for(citation, target)
        {
            let guard = security_anchor_matches_in(text, language);
            return header_anchor_matches_with(
                text,
                header,
                HeaderUse::Read,
                guard,
                language,
                &extra,
            );
        }
        rules.matches_in(kind, target, text, language)
    }

    /// Resolve (and cache) repo-confined constant/default header bindings for
    /// `AnchorTarget::ApiKey` citations (issue #211).
    ///
    /// Gathers comment-stripped bindings in order from:
    /// 1. the cited file,
    /// 2. same-directory non-test siblings with the same extension,
    /// 3. referenced same-repo package directories (parent directories whose
    ///    Blood `namespace` is referenced, `pkg/...` / `src/...` paths matching
    ///    a referenced Blood namespace, or Go imported package suffixes).
    ///
    /// All reads go through [`Self::load_source`] (strictly repo-confined) and
    /// respect [`MAX_HEADER_BINDING_FILES`] and [`MAX_HEADER_BINDING_BYTES`].
    fn header_bindings_for(
        &self,
        citation: &Citation,
        target: &AnchorTarget,
    ) -> Option<Arc<param_source::ExtractedBindings>> {
        if !matches!(target, AnchorTarget::ApiKey(_)) {
            return None;
        }
        if let Ok(cache) = self.header_bindings.lock()
            && let Some(cached) = cache.get(&citation.file).cloned()
        {
            return Some(cached);
        }
        let cited_cached = self.load_source(&citation.file).ok()?;
        let language = anchor_language(&cited_cached.resolved);
        let syntax = lookup_syntax(language)?;
        let ext = cited_cached
            .resolved
            .extension()
            .and_then(OsStr::to_str)?
            .to_owned();

        let mut merged = param_source::ExtractedBindings::default();
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut files_read = 0usize;
        let mut bytes_read = 0usize;
        let mut blood_refs: BTreeSet<String> = BTreeSet::new();
        let mut go_imports: BTreeSet<String> = BTreeSet::new();

        let ingest = |rel: &str,
                      merged: &mut param_source::ExtractedBindings,
                      visited: &mut BTreeSet<String>,
                      files_read: &mut usize,
                      bytes_read: &mut usize|
         -> Option<String> {
            let norm = rel.replace('\\', "/");
            if visited.contains(&norm) || *files_read >= MAX_HEADER_BINDING_FILES {
                return None;
            }
            let cached = self.load_source(&norm).ok()?;
            let size = cached.content.len();
            if bytes_read.saturating_add(size) > MAX_HEADER_BINDING_BYTES {
                return None;
            }
            visited.insert(norm);
            *files_read += 1;
            *bytes_read += size;
            let text = cached.full_anchor_text();
            let literals = literal_spans(&text, language);
            merged.merge(param_source::ExtractedBindings::extract(
                syntax, &text, &literals,
            ));
            Some(text)
        };

        // 1. Cited file itself.
        if let Some(text) = ingest(
            &citation.file,
            &mut merged,
            &mut visited,
            &mut files_read,
            &mut bytes_read,
        ) {
            if syntax == Syntax::Blood {
                blood_refs.extend(blood_referenced_prefixes(&text));
            } else if syntax == Syntax::Go {
                go_imports.extend(go_import_paths(&text));
            }
        }

        // 2. Same-directory sibling files (same extension, non-test).
        let cited_dir = Path::new(&citation.file)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        for sibling in list_same_ext_siblings(&self.repo_root, cited_dir, &ext) {
            if let Some(text) = ingest(
                &sibling,
                &mut merged,
                &mut visited,
                &mut files_read,
                &mut bytes_read,
            ) {
                if syntax == Syntax::Blood {
                    blood_refs.extend(blood_referenced_prefixes(&text));
                } else if syntax == Syntax::Go {
                    go_imports.extend(go_import_paths(&text));
                }
            }
        }

        // 3. Referenced packages in the same repo (bounded, repo-confined).
        if syntax == Syntax::Blood && !blood_refs.is_empty() {
            let mut candidate_dirs: Vec<PathBuf> = Vec::new();
            let mut visited_dirs: BTreeSet<PathBuf> = BTreeSet::new();
            visited_dirs.insert(cited_dir.to_path_buf());

            // Ancestor directories (e.g. `pkg/gate/http` -> `pkg/gate`).
            let mut dir = cited_dir.to_path_buf();
            for _ in 0..MAX_HEADER_BINDING_PARENT_LEVELS {
                let Some(parent) = dir.parent() else {
                    break;
                };
                if parent == dir {
                    break;
                }
                dir = parent.to_path_buf();
                if visited_dirs.insert(dir.clone()) {
                    candidate_dirs.push(dir.clone());
                }
            }

            // Direct namespace-to-directory mapping (e.g. `keel.gate.http` ->
            // `pkg/gate/http`, `src/gate/http`, `gate/http`).
            for ns in &blood_refs {
                let segs: Vec<&str> = ns.split('.').collect();
                if segs.len() >= 2 {
                    let tail = segs[1..].join("/");
                    for root in ["pkg", "src", ""] {
                        let cand = if root.is_empty() {
                            PathBuf::from(&tail)
                        } else {
                            PathBuf::from(root).join(&tail)
                        };
                        if visited_dirs.insert(cand.clone()) {
                            candidate_dirs.push(cand);
                        }
                    }
                }
            }

            // Process queue so a referenced package (e.g. `keel.gate.http`)
            // can pull in its own referenced package (`keel.gate`).
            let mut idx = 0usize;
            while idx < candidate_dirs.len() && files_read < MAX_HEADER_BINDING_FILES {
                let cand = candidate_dirs[idx].clone();
                idx += 1;
                let files = list_same_ext_siblings(&self.repo_root, &cand, &ext);
                if files.is_empty() {
                    continue;
                }
                // Verify at least one file declares a referenced namespace.
                let mut matches_ref = false;
                let mut preloaded: Vec<String> = Vec::new();
                for rel in files {
                    if files_read + preloaded.len() >= MAX_HEADER_BINDING_FILES {
                        break;
                    }
                    let Ok(cached) = self.load_source(&rel) else {
                        continue;
                    };
                    if bytes_read + cached.content.len() > MAX_HEADER_BINDING_BYTES {
                        continue;
                    }
                    let text = cached.full_anchor_text();
                    if let Some(ns) = blood_declared_namespace(&text)
                        && blood_refs.contains(ns)
                    {
                        matches_ref = true;
                    }
                    preloaded.push(rel);
                }
                if !matches_ref {
                    continue;
                }
                for rel in preloaded {
                    if let Some(text) = ingest(
                        &rel,
                        &mut merged,
                        &mut visited,
                        &mut files_read,
                        &mut bytes_read,
                    ) {
                        for new_ns in blood_referenced_prefixes(&text) {
                            if blood_refs.insert(new_ns.clone()) {
                                let segs: Vec<&str> = new_ns.split('.').collect();
                                if segs.len() >= 2 {
                                    let tail = segs[1..].join("/");
                                    for root in ["pkg", "src", ""] {
                                        let next_dir = if root.is_empty() {
                                            PathBuf::from(&tail)
                                        } else {
                                            PathBuf::from(root).join(&tail)
                                        };
                                        if visited_dirs.insert(next_dir.clone()) {
                                            candidate_dirs.push(next_dir);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        } else if syntax == Syntax::Go && !go_imports.is_empty() {
            for import_path in go_imports {
                let segs: Vec<&str> = import_path.split('/').collect();
                for start in 0..segs.len() {
                    let tail = segs[start..].join("/");
                    let cand = Path::new(&tail);
                    if cand.is_absolute() || cand.components().any(|c| c == Component::ParentDir) {
                        continue;
                    }
                    let files = list_same_ext_siblings(&self.repo_root, cand, &ext);
                    if !files.is_empty() {
                        for rel in files {
                            let _ = ingest(
                                &rel,
                                &mut merged,
                                &mut visited,
                                &mut files_read,
                                &mut bytes_read,
                            );
                        }
                        break;
                    }
                }
                if files_read >= MAX_HEADER_BINDING_FILES {
                    break;
                }
            }
        }

        let arc = Arc::new(merged);
        if let Ok(mut cache) = self.header_bindings.lock() {
            cache.insert(citation.file.clone(), Arc::clone(&arc));
        }
        Some(arc)
    }

    /// The cited text for a target that is an allowed value, a bound or a
    /// pattern, and `None` for any other. Those are read from string literals
    /// and attributes that the other anchors do not look at.
    #[must_use]
    pub fn constraint_text(&self, citation: &Citation, target: &AnchorTarget) -> Option<String> {
        if !matches!(target, AnchorTarget::Constraint { .. }) {
            return None;
        }
        let cached = self.load_source(&citation.file).ok()?;
        Some(cached.constraint_text(citation.start_line, citation.end_line))
    }

    /// Verify an uncited `Description` annotation gated on its parent element.
    ///
    /// Returns [`ElementResult::Kept`] with [`Evidence::Inferred`] when the
    /// parent element passed verification, and
    /// [`ElementResult::Dropped`] with [`DropReason::AnchorMismatch`] (fully
    /// loggable via [`DroppedElement::into_drop_record`]) otherwise.
    #[must_use]
    pub fn verify_description(
        &self,
        task_id: impl Into<String>,
        pointer: impl Into<String>,
        parent_verified: bool,
    ) -> ElementResult {
        let request = ElementRequest::description(task_id, pointer, parent_verified);
        self.verify_element_citation(&request, &AnchorRules::empty())
    }

    /// Verify a batch of elements, partitioning kept elements and drop records
    /// while preserving input order.
    ///
    /// Accounting conservation holds: `kept.len() + dropped.len() ==
    /// elements.len()`.
    #[must_use]
    pub fn verify_element_batch(
        &self,
        elements: &[ElementRequest],
        rules: &AnchorRules<'_>,
    ) -> ElementBatchResult {
        let mut result = ElementBatchResult::default();
        for element in elements {
            match self.verify_element_citation(element, rules) {
                ElementResult::Kept(kept) => result.kept.push(kept),
                ElementResult::Dropped(dropped) => result.dropped.push(dropped),
            }
        }
        result
    }

    /// Find matching spans in the same confined file where this citation's
    /// exact normalized snippet text still appears.
    ///
    /// Used by assembly re-verification to detect a citation whose code merely
    /// moved (for example lines were inserted above it). The exact cited range
    /// is excluded, but a same-start span with a corrected `end_line` is
    /// reported when only the cited end was wrong. Candidates are returned
    /// nearest-first relative to the original `start_line`, then by ascending
    /// line. A snippet wider than the citation gate's span cap or a
    /// missing/unreadable/escaping file yields no candidates.
    #[must_use]
    pub fn relocate_citation(&self, citation: &Citation) -> Vec<Citation> {
        let Ok(cached) = self.load_source(&citation.file) else {
            return Vec::new();
        };
        let file_lines: Vec<&[u8]> = cached.normalized.iter().map(Vec::as_slice).collect();
        relocate_in_lines(citation, &file_lines, MAX_SPAN_LINE_DIFF, false)
    }

    /// Re-verify one declared dependency span against the working tree
    /// (issue #103).
    ///
    /// The dependency is the source outside an element's own citation that its
    /// claim relies on (a type definition, helper, serialized-field `impl`,
    /// `$ref` target, or module declaration). Rules:
    ///
    /// - the file must be confined to the repository and readable
    ///   ([`DependencyOutcome::Stale`] with
    ///   [`DependencyStaleReason::FileMissing`] otherwise);
    /// - a recorded range must be positive and ordered
    ///   ([`DependencyStaleReason::RangeInvalid`]);
    /// - when a snippet was recorded, the source at the range must still equal
    ///   it. If it no longer does but the exact snippet occurs exactly once
    ///   elsewhere in the same file, the dependency is
    ///   [`DependencyOutcome::Relocated`] to the new range (mirroring citation
    ///   relocation); zero or several occurrences are stale
    ///   ([`DependencyStaleReason::ContentMismatch`]) rather than guessed;
    /// - a file-only dependency is unchanged as long as the file exists.
    ///
    /// Unlike a model citation, a dependency has no span cap: adapter-recorded
    /// declarations (a whole struct, a module block) may legitimately be
    /// longer than the anti-gaming citation cap.
    #[must_use]
    pub fn verify_dependency(&self, dependency: &Dependency) -> DependencyOutcome {
        if !dependency.is_valid() {
            return DependencyOutcome::Stale {
                reason: DependencyStaleReason::RangeInvalid,
                current: None,
            };
        }
        let Ok(cached) = self.load_source(&dependency.file) else {
            return DependencyOutcome::Stale {
                reason: DependencyStaleReason::FileMissing,
                current: None,
            };
        };
        let total = cached.normalized.len();
        let Some((start, end)) = dependency.span() else {
            // File-only dependency: existence is all that can be checked.
            return DependencyOutcome::Unchanged;
        };
        let start_index = start as usize - 1;
        let current = if start_index < total {
            let bounded_end = (end as usize).min(total).max(start as usize);
            Some(
                cached.normalized[start_index..bounded_end]
                    .iter()
                    .map(|line| String::from_utf8_lossy(line))
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        } else {
            None
        };
        // A recorded range that extends past the end of the file is invalid,
        // whether or not a snippet was stored (review L3).
        if end as usize > total {
            return DependencyOutcome::Stale {
                reason: DependencyStaleReason::RangeInvalid,
                current,
            };
        }
        let Some(snippet) = dependency.snippet.as_deref() else {
            return if current.is_some() {
                DependencyOutcome::Unchanged
            } else {
                DependencyOutcome::Stale {
                    reason: DependencyStaleReason::RangeInvalid,
                    current: None,
                }
            };
        };
        let snippet_lines = normalized_lines(snippet.as_bytes());
        if snippet_lines.is_empty() {
            return DependencyOutcome::Stale {
                reason: DependencyStaleReason::RangeInvalid,
                current,
            };
        }
        if current.as_deref().is_some_and(|text| {
            normalized_lines(text.as_bytes())
                .iter()
                .eq(snippet_lines.iter())
        }) {
            return DependencyOutcome::Unchanged;
        }
        let file_lines: Vec<&[u8]> = cached.normalized.iter().map(Vec::as_slice).collect();
        let span_lines = snippet_lines.len();
        if span_lines > file_lines.len() {
            return DependencyOutcome::Stale {
                reason: DependencyStaleReason::ContentMismatch,
                current,
            };
        }
        let mut starts: Vec<u32> = (0..=file_lines.len() - span_lines)
            .filter(|at| file_lines[*at..*at + span_lines] == snippet_lines[..])
            .map(|at| u32::try_from(at + 1).unwrap_or(u32::MAX))
            .collect();
        match starts.len() {
            1 => {
                let new_start = starts.pop().unwrap_or(start);
                let mut relocated = dependency.clone();
                relocated.start_line = Some(new_start);
                relocated.end_line =
                    Some(new_start.saturating_add(u32::try_from(span_lines - 1).unwrap_or(0)));
                DependencyOutcome::Relocated(relocated)
            }
            // Zero occurrences: the declaration changed or disappeared. Several:
            // ambiguous, so fail closed instead of guessing which one is ours.
            _ => DependencyOutcome::Stale {
                reason: DependencyStaleReason::ContentMismatch,
                current,
            },
        }
    }

    /// Current normalized source text occupying the citation's original line
    /// range, bounded by the file length. Returns `None` when the file is
    /// missing/unreadable/escaping or the range starts outside the file.
    #[must_use]
    pub fn source_span_text(&self, citation: &Citation) -> Option<String> {
        let cached = self.load_source(&citation.file).ok()?;
        let total = cached.normalized.len();
        let start = citation.start_line as usize;
        if start == 0 || start > total {
            return None;
        }
        let end = (citation.end_line as usize).min(total).max(start);
        let text = cached.normalized[start - 1..end]
            .iter()
            .map(|line| String::from_utf8_lossy(line))
            .collect::<Vec<_>>()
            .join("\n");
        Some(text)
    }

    /// Load (or reuse the cached) resolved file, raw content, and normalized
    /// lines for one cited path.
    fn load_source(&self, cited: &str) -> Result<Arc<CachedSource>, CitationFailure> {
        if let Some(cached) = self
            .cache
            .lock()
            .ok()
            .and_then(|cache| cache.get(cited).cloned())
        {
            return Ok(cached);
        }
        let resolved = self.confine(cited)?;
        let content = fs::read(&resolved).map_err(|error| CitationFailure::UnreadableFile {
            resolved: resolved.clone(),
            kind: error.kind(),
        })?;
        let normalized = normalized_lines(&content)
            .into_iter()
            .map(<[u8]>::to_vec)
            .collect();
        let cached = Arc::new(CachedSource {
            resolved,
            content,
            normalized,
            scanned: OnceLock::new(),
            constraints: OnceLock::new(),
        });
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(cited.to_owned(), Arc::clone(&cached));
        }
        Ok(cached)
    }

    fn check(
        &self,
        citation: &Citation,
        anchor: Option<LanguageAnchorPredicate<'_>>,
        verify_snippet: bool,
    ) -> CitationCheck {
        // Rule 1: repo confinement (absolute paths, `..` traversal,
        // escaping symlinks, existence and regular-file check), cached per
        // cited path by `load_source`.
        let cached = match self.load_source(&citation.file) {
            Ok(cached) => cached,
            Err(failure) => {
                return CitationCheck {
                    facts: CitationFacts {
                        file_exists: false,
                        range_valid: false,
                        span_within_cap: false,
                        snippet_matches: false,
                        anchor_matches: false,
                    },
                    failure: Some(failure),
                };
            }
        };
        let resolved = &cached.resolved;

        // Rules 2 and 3: range validity, anti-gaming span cap, and snippet
        // normalization/verbatim comparison.
        let file_lines: Vec<&[u8]> = cached.normalized.iter().map(Vec::as_slice).collect();
        if let Err(check) = check_range_and_snippet(citation, &file_lines, verify_snippet) {
            return check;
        }
        let start = citation.start_line;
        let end = citation.end_line;
        // Rule 5 extension point (owned by the anchor layer): evaluate the
        // anchor predicate over the comment-stripped span text. With no
        // predicate (rules 1–4 only) the fact is reported as `true`,
        // pending the caller-owned anchor check.
        let anchor_matches = match anchor {
            None => true,
            Some(predicate) => {
                predicate(&cached.anchor_text(start, end), anchor_language(resolved))
            }
        };
        CitationCheck {
            facts: CitationFacts {
                file_exists: true,
                range_valid: true,
                span_within_cap: true,
                snippet_matches: true,
                anchor_matches,
            },
            failure: if anchor_matches {
                None
            } else {
                Some(CitationFailure::AnchorMismatch)
            },
        }
    }

    /// Resolve a cited path to a canonical, repo-confined regular file
    /// (rule 1).
    ///
    /// Rejection order: absolute path, `..` component, missing path (or
    /// dangling symlink), symlink resolving outside the repo root
    /// (intermediate symlinked components included, because `canonicalize`
    /// resolves the whole chain), non-regular file.
    fn confine(&self, cited: &str) -> Result<PathBuf, CitationFailure> {
        let relative = Path::new(cited);
        if relative.is_absolute() {
            return Err(CitationFailure::AbsolutePath {
                cited: cited.to_owned(),
            });
        }
        if relative
            .components()
            .any(|component| component == Component::ParentDir)
        {
            return Err(CitationFailure::ParentTraversal {
                cited: cited.to_owned(),
            });
        }
        let joined = self.repo_root.join(relative);
        let resolved = fs::canonicalize(&joined).map_err(|_| CitationFailure::FileMissing {
            cited: cited.to_owned(),
        })?;
        if !resolved.starts_with(&self.repo_root) {
            return Err(CitationFailure::EscapingSymlink {
                cited: cited.to_owned(),
                resolved,
            });
        }
        // `resolved` is canonical, so this cannot be a symlink itself.
        if !resolved.is_file() {
            return Err(CitationFailure::NotARegularFile { resolved });
        }
        Ok(resolved)
    }
}

/// True when `path` is a Rust source file (`.rs`), selecting the Rust
/// comment-stripping rules (line-leading attribute preservation).
#[must_use]
pub fn is_rust_path(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()) == Some("rs")
}

/// True when `path` is a JavaScript/TypeScript source file (`.js`, `.jsx`,
/// `.mjs`, `.cjs`, `.ts`, `.tsx`, `.mts`, `.cts`), selecting
/// [`AnchorLanguage::JavaScript`] and JS comment rules.
#[must_use]
pub fn is_javascript_path(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts")
    )
}

/// True when `path` is a Go source file (`.go`), selecting
/// [`AnchorLanguage::Go`] and Go comment rules.
#[must_use]
pub fn is_go_path(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()) == Some("go")
}

/// True when `path` is a Python source file (`.py`, `.pyi`, `.pyw`),
/// selecting [`AnchorLanguage::Python`].
#[must_use]
pub fn is_python_path(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("py" | "pyi" | "pyw")
    )
}

/// Select the anchor lexer from a source path. Files without a dedicated
/// lexer use the rules of their language family
/// ([`crate::core::lexical::family_of`]).
#[must_use]
pub fn anchor_language(path: &Path) -> AnchorLanguage {
    if is_rust_path(path) {
        AnchorLanguage::Rust
    } else if is_javascript_path(path) {
        AnchorLanguage::JavaScript
    } else if is_go_path(path) {
        AnchorLanguage::Go
    } else if is_python_path(path) {
        AnchorLanguage::Python
    } else {
        let lower =
            |part: Option<&OsStr>| part.and_then(OsStr::to_str).map(str::to_ascii_lowercase);
        let (name, extension) = (lower(path.file_name()), lower(path.extension()));
        AnchorLanguage::Other(lexical::family_of(
            name.as_deref().map(lexical::name_stem),
            extension.as_deref(),
        ))
    }
}

/// Produce the comment-stripped, multiline-string-masked text used by rule 5
/// for an inclusive source span. Line positions are preserved. Invalid or
/// empty ranges produce an empty string.
///
/// This is also the lexical substrate for `verify-citations` symbol claims, so
/// identifiers in comments and string literals cannot count as code symbols.
#[must_use]
pub fn anchor_text_for_span(path: &Path, full_text: &str, start: u32, end: u32) -> String {
    let language = anchor_language(path);
    if language == AnchorLanguage::Go {
        if start == 0 || end < start {
            return String::new();
        }
        return go_anchor_text(full_text, start, end);
    }
    if language == AnchorLanguage::JavaScript {
        let stripped_full = js_strip_comments_preserve_len(full_text);
        let raw_lines: Vec<&str> = stripped_full.split('\n').collect();
        let first = (start as usize).saturating_sub(1);
        let last = (end as usize).min(raw_lines.len());
        if first >= last || start == 0 {
            return String::new();
        }
        let span_stripped = raw_lines[first..last]
            .iter()
            .map(|line| line.trim_end_matches('\r').trim_end())
            .collect::<Vec<_>>()
            .join("\n");
        let spans = find_string_spans(&stripped_full, AnchorLanguage::JavaScript);
        let mut line_starts = Vec::with_capacity(raw_lines.len());
        let mut offset = 0usize;
        for line in &raw_lines {
            line_starts.push(offset);
            offset += line.len() + 1;
        }
        let continuation_lines: Vec<bool> = (first..last)
            .map(|line_idx| {
                let line_start = *line_starts.get(line_idx).unwrap_or(&usize::MAX);
                spans
                    .iter()
                    .any(|span| span.content_start < line_start && line_start <= span.content_end)
            })
            .collect();
        let mut lines: Vec<&str> = span_stripped.split('\n').collect();
        for (idx, continuation) in continuation_lines.iter().enumerate() {
            if *continuation && idx < lines.len() {
                lines[idx] = "";
            }
        }
        return lines.join("\n");
    }

    if let AnchorLanguage::Other(family) = language {
        let lines = normalized_lines(full_text.as_bytes());
        if start == 0 || end < start || end as usize > lines.len() {
            return String::new();
        }
        return join_trimmed(&scan_file(family, &lines)[(start - 1) as usize..end as usize]);
    }

    let is_rust = language == AnchorLanguage::Rust;
    let masked_rust;
    let effective_full_text = if is_rust {
        masked_rust = mask_rust_block_comments_preserve_len(full_text);
        masked_rust.as_str()
    } else {
        full_text
    };
    let normalized = normalized_lines(effective_full_text.as_bytes());
    if start == 0 || end < start || end as usize > normalized.len() {
        return String::new();
    }
    let span_text = normalized[(start - 1) as usize..end as usize]
        .iter()
        .map(|line| String::from_utf8_lossy(line))
        .collect::<Vec<_>>()
        .join("\n");
    let stripped = strip_comments(&span_text, is_rust);
    if is_rust {
        let initial_state = string_line_state_before(effective_full_text, start);
        mask_multiline_raw_strings(&stripped, &span_text, initial_state)
    } else {
        let initial_state = python_line_state_before(full_text, start);
        mask_multiline_python_strings(&stripped, &span_text, initial_state)
    }
}

/// Attributes that say something about the values of what follows.
const CONSTRAINT_ATTRIBUTES: [&str; 6] =
    ["serde", "validate", "garde", "schemars", "schema", "param"];

/// A Rust or Python file in which comments, strings of more than one line,
/// Python's triple-quoted strings and attributes other than
/// [`CONSTRAINT_ATTRIBUTES`] are blank. Other strings are kept in full, also
/// with a `#` or `//` inside. Lines stay where they are.
pub(crate) fn constraint_source(source: &str, language: AnchorLanguage) -> String {
    let rust = language == AnchorLanguage::Rust;
    let masked = if rust {
        mask_rust_block_comments_preserve_len(source)
    } else {
        source.to_owned()
    };
    let source = masked.as_str();
    let bytes = source.as_bytes();
    let line_end = |at: usize| source[at..].find('\n').map_or(source.len(), |end| at + end);
    let mut out = String::with_capacity(source.len());
    let mut at = 0;
    // What to leave out of a `cfg_attr`, from the last part to the first.
    let mut parts: Vec<(usize, usize)> = Vec::new();
    while at < bytes.len() {
        while parts.pop_if(|(start, _)| *start < at).is_some() {}
        let blank = if let Some((_, end)) = parts.pop_if(|(start, _)| *start == at) {
            Some(end)
        } else if rust && source[at..].starts_with("//") || !rust && bytes[at] == b'#' {
            Some(line_end(at))
        } else if rust && bytes[at] == b'#' {
            rust_attribute(source, at).and_then(|(name, end)| {
                if name == "cfg_attr"
                    && let Some(end) = end
                {
                    parts = conditional_parts(source, at, end);
                }
                let end = end.unwrap_or_else(|| line_end(at));
                if !parts.is_empty() {
                    return None;
                }
                (!CONSTRAINT_ATTRIBUTES.contains(&name)).then_some(end)
            })
        } else if let Some(end) = skip_string_literal_at(source, at, language) {
            let mut end = end.clamp(at + 1, source.len());
            while !source.is_char_boundary(end) {
                end += 1;
            }
            let literal = &source[at..end];
            // A docstring on one line is no value, but `Field(pattern=r"""^a$""")` is.
            let triple = !rust
                && (literal.contains("\"\"\"") || literal.contains("'''"))
                && !out.trim_end().ends_with(['=', '(', ',', '[']);
            if !triple && !literal.contains('\n') {
                out.push_str(literal);
                at = end;
                continue;
            }
            Some(end)
        } else {
            None
        };
        if let Some(end) = blank {
            out.extend(
                source[at..end]
                    .chars()
                    .map(|c| if c == '\n' { '\n' } else { ' ' }),
            );
            at = end;
        } else {
            let end = next_char_boundary(source, at);
            out.push_str(&source[at..end]);
            at = end;
        }
    }
    out
}

/// What is not one of [`CONSTRAINT_ATTRIBUTES`] in the `#[cfg_attr(...)]` from
/// `start` to `end`, from the last part to the first, so that
/// `cfg_attr(feature = "x", serde(rename = "f"))` reads as `serde(rename = "f")`.
/// Empty when nothing in it is.
fn conditional_parts(source: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    // Behind the `#[`, which stays, and before the `]`.
    let Some(open) = source[start..end].find('[') else {
        return Vec::new();
    };
    let mut from = start + open + 1;
    let last = end - usize::from(source[..end].ends_with(']'));
    let mut at = from;
    let mut parts = Vec::new();
    while at < last {
        if let Some(next) = skip_string_literal_at(source, at, AnchorLanguage::Rust) {
            at = next.max(next_char_boundary(source, at));
            continue;
        }
        if let Some(next) = line_comment_end(source, at) {
            at = next;
            continue;
        }
        let length = source[at..last].find(|c| !word(c)).unwrap_or(last - at);
        if length == 0 {
            at = next_char_boundary(source, at);
            continue;
        }
        let name = &source[at..at + length];
        let call = source[at + length..last].trim_start().starts_with('(');
        if !call || !CONSTRAINT_ATTRIBUTES.contains(&name) {
            at += length;
            continue;
        }
        if from < at {
            parts.push((from, at));
        }
        at += length;
        let mut depth = 0_usize;
        while at < last {
            if let Some(next) = skip_string_literal_at(source, at, AnchorLanguage::Rust) {
                at = next.max(next_char_boundary(source, at));
                continue;
            }
            if let Some(next) = line_comment_end(source, at) {
                at = next;
                continue;
            }
            match source.as_bytes()[at] {
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                _ => {}
            }
            let closed = source.as_bytes()[at] == b')' && depth == 0;
            at = next_char_boundary(source, at);
            if closed {
                break;
            }
        }
        from = at;
    }
    if parts.is_empty() {
        return parts;
    }
    if from < last {
        parts.push((from, last));
    }
    parts.reverse();
    parts
}

/// The end of the line when a `//` comment starts at `at`.
fn line_comment_end(source: &str, at: usize) -> Option<usize> {
    let rest = source[at..].strip_prefix("//")?;
    Some(rest.find('\n').map_or(source.len(), |end| at + 2 + end))
}

/// The name of the attribute at `at` and where it ends, if it does.
fn rust_attribute(source: &str, at: usize) -> Option<(&str, Option<usize>)> {
    let inner = source[at + 1..].strip_prefix('!').is_some();
    let open = at + 1 + usize::from(inner);
    let body = source[open..].strip_prefix('[')?.trim_start();
    let name = &body[..body
        .find(|c: char| !c.is_alphanumeric() && c != '_')
        .unwrap_or(body.len())];
    let mut depth = 0_usize;
    let mut next = open;
    while next < source.len() {
        if let Some(end) = skip_string_literal_at(source, next, AnchorLanguage::Rust) {
            next = end.max(next + 1);
            continue;
        }
        if let Some(end) = line_comment_end(source, next) {
            next = end;
            continue;
        }
        match source.as_bytes()[next] {
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some((name, Some(next + 1)));
                }
            }
            _ => {}
        }
        next = next_char_boundary(source, next);
    }
    Some((name, None))
}

/// The lines of a whole file under its family's rules. Comments and strings can
/// open above a span and end below it, so a span is never scanned alone.
fn scan_file(family: Family, lines: &[impl AsRef<[u8]>]) -> Vec<String> {
    let lines: Vec<_> = lines
        .iter()
        .map(|line| String::from_utf8_lossy(line.as_ref()))
        .collect();
    let lines: Vec<&str> = lines.iter().map(AsRef::as_ref).collect();
    lexical::scan_text(family, &lines)
}

fn join_trimmed(lines: &[String]) -> String {
    lines
        .iter()
        .map(|line| line.trim_end())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Blank Rust `/* ... */` block comments (including nested ones) while
/// preserving byte length and line positions. String, raw-string, and char
/// literals and `//` line comments are skipped so comment markers inside them
/// are not treated as block-comment delimiters. Unterminated block comments
/// mask through the end of the text (fail closed).
fn mask_rust_block_comments_preserve_len(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let end = rust_block_comment_end(source, i).unwrap_or(bytes.len());
            for byte in &mut out[i..end] {
                if *byte != b'\n' && *byte != b'\r' {
                    *byte = b' ';
                }
            }
            i = end;
            continue;
        }
        if let Some(after) = skip_string_literal_at(source, i, AnchorLanguage::Rust) {
            i = after.max(i + 1);
            continue;
        }
        i = next_char_boundary(source, i);
    }
    String::from_utf8(out).unwrap_or_else(|_| source.to_owned())
}

/// Strip comments using the lexical rules of `language`.
///
/// Rust and Python keep the fail-closed line cutting documented on
/// [`strip_comments`]. JavaScript strips `//` and `/* ... */` comments outside
/// single/double/template/regex literals, preserving line positions. Other
/// files use their family's rules ([`crate::core::lexical::scan_text`]).
#[must_use]
pub fn strip_comments_in(source: &str, language: AnchorLanguage) -> String {
    match language {
        AnchorLanguage::Rust => strip_comments(source, true),
        AnchorLanguage::Python => strip_comments(source, false),
        AnchorLanguage::Other(family) => join_trimmed(&lexical::scan_text(
            family,
            &source.lines().collect::<Vec<_>>(),
        )),
        AnchorLanguage::JavaScript => {
            let masked = js_strip_comments_preserve_len(source);
            masked
                .lines()
                .map(|line| line.trim_end())
                .collect::<Vec<_>>()
                .join("\n")
        }
        AnchorLanguage::Go => {
            let masked = lex_go(source).no_comments;
            masked
                .lines()
                .map(|line| line.trim_end())
                .collect::<Vec<_>>()
                .join("\n")
        }
    }
}

/// Strip `//` and `#` line comments from source text (rule 4), so identifiers
/// mentioned only in comments never pass anchor checks.
///
/// # Minimal fail-closed design
///
/// Comment text must never survive to anchor checks; over-stripping code or
/// string literals is acceptable and deliberate. There is no string, char,
/// lifetime or raw-string state machine. Each line is cut at the **earliest**
/// occurrence of `//` or `#`, with exactly one narrowly justified exception:
///
/// - **Rust (`.rs`, `is_rust = true`) line-leading `serde` attributes:** a
///   `#[serde(...)]` or `#![serde(...)]` that starts at line start (after
///   optional whitespace) and is bracket-balanced on the line is preserved,
///   respecting double-quoted strings inside the attribute so
///   `#[serde(rename = "foo")]` and `#[serde(rename = "a]b")]` survive as
///   anchor evidence (blueprint §5 accepts `#[serde(rename = "<name>")]` as
///   attribute anchor evidence). Outside those strings, any comment marker
///   (`//`, `/*`, `#`) disqualifies the line, so `#[serde( // comment )]`
///   cannot smuggle comment text inside a preserved attribute; the line is
///   then cut at its leading `#`. After the closing `]`, scanning continues
///   and the line is cut at any later `//` or `#`. Unbalanced attributes
///   (e.g. a multi-line `#[serde(`) are not preserved and are stripped at
///   their `#`. Non-`serde` attributes (`#[doc = "..."]`, `#[allow(...)]`,
///   `#[derive(...)]`) are stripped like comments, so doc text never passes
///   as an anchor.
/// - **Everything else** — `.rs` outside a line-leading `serde` attribute,
///   and Python files — is cut at the earliest `//` or `#` unconditionally.
///   Other languages do not use this function; see [`strip_comments_in`].
///
/// Consequences, all in the fail-closed (over-stripping) direction:
///
/// - Comment markers inside string/char/raw-string literals truncate the
///   line: `"https://x"`, `r#"…"#`, `"a # b"`, `'#'` keep only the text
///   before the marker. A line ending in an unterminated quote can never hide
///   a later comment.
/// - Python `//` floor division truncates like a Rust comment.
/// - Rust `#` anywhere but a balanced line-leading `serde` attribute
///   (including other attributes, `#[...]` mid-line, raw strings, and Python
///   comments that start with `#[` or `#!`) is stripped.
/// - The kept prefix of a cut line has its trailing whitespace trimmed.
/// - Output preserves line positions: one line per input line, joined with
///   `\n`; fully commented lines become empty lines.
///
/// Callers should pass `is_rust_path(path)` for the cited file.
#[must_use]
pub fn strip_comments(source: &str, is_rust: bool) -> String {
    source
        .lines()
        .map(|line| strip_line(line, is_rust))
        .collect::<Vec<_>>()
        .join("\n")
}

/// String-literal line state used by the multiline raw-string mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineStringState {
    /// Outside any string literal.
    Code,
    /// Inside a multiline normal (double-quoted) string.
    DoubleQuoted,
    /// Inside a multiline raw string with this many `#` delimiters.
    Raw(usize),
}

/// Mask lines that are inside or continue a multiline Rust raw (or normal
/// double-quoted) string on top of the fail-closed [`strip_comments`] output.
///
/// The reviewed line stripper cuts at `#` (so `r#"..."#` is already truncated
/// fail-closed), but continuation lines of a multiline string could otherwise
/// survive as apparent code. This line-state scanner runs over the original
/// span lines — seeded with the state computed from the full file lines before
/// the span — and blanks every continuation line until the matching closer (or
/// the end of the span). Over-masking is deliberate and fail-closed.
fn mask_multiline_raw_strings(
    stripped: &str,
    original: &str,
    initial_state: LineStringState,
) -> String {
    let original_lines: Vec<&str> = original.lines().collect();
    let stripped_lines: Vec<&str> = stripped.lines().collect();
    let mut state = initial_state;
    let mut out = Vec::with_capacity(stripped_lines.len());
    for (idx, line) in stripped_lines.iter().enumerate() {
        let original_line = original_lines.get(idx).copied().unwrap_or("");
        let (new_state, masked) = scan_string_line_state(original_line, state);
        state = new_state;
        if masked {
            out.push(String::new());
        } else {
            out.push((*line).to_owned());
        }
    }
    out.join("\n")
}

/// Compute the string-literal state entering 1-based `start_line` of
/// `full_text` by scanning every full-file line before the cited span, so a
/// citation that starts inside a multiline raw or double-quoted string is
/// still masked.
fn string_line_state_before(full_text: &str, start_line: u32) -> LineStringState {
    let mut state = LineStringState::Code;
    let lines_before = start_line.saturating_sub(1) as usize;
    for line in full_text.lines().take(lines_before) {
        state = scan_string_line_state(line, state).0;
    }
    state
}

/// Advance the string-literal state across one original (unstripped) line and
/// report whether the line is string content that must be masked.
///
/// Normal double-quoted strings and Rust char literals are skipped (honoring
/// escapes) before raw-string prefixes are considered, and raw prefixes are
/// only accepted at identifier token boundaries, so a `r"` inside `"foo r"`
/// cannot hide a real `r#"` opener on the same line. `//` comments outside
/// strings end the scan.
fn scan_string_line_state(line: &str, entering: LineStringState) -> (LineStringState, bool) {
    let mut masked = false;
    let mut start = 0;
    match entering {
        LineStringState::Code => {}
        LineStringState::DoubleQuoted => {
            masked = true;
            match closing_double_quote(line, 0) {
                Some(close) => start = close + 1,
                None => return (LineStringState::DoubleQuoted, true),
            }
        }
        LineStringState::Raw(hashes) => {
            masked = true;
            match find_raw_string_close(line, 0, hashes) {
                Some((_, after_end)) => start = after_end,
                None => return (LineStringState::Raw(hashes), true),
            }
        }
    }
    (scan_code_segment(&line[start..]), masked)
}

/// Scan a code segment (not starting inside a string literal) for string
/// literals and `//` comments, returning the string state at the segment end.
fn scan_code_segment(segment: &str) -> LineStringState {
    let bytes = segment.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => return LineStringState::Code,
            b'"' => match closing_double_quote(segment, i + 1) {
                Some(close) => i = close + 1,
                None => return LineStringState::DoubleQuoted,
            },
            b'\'' => match closing_single_quote_on_line(segment, i + 1, AnchorLanguage::Rust) {
                Some(close) => i = close + 1,
                None => i = next_char_boundary(segment, i),
            },
            _ => {
                if let Some((content_start, hashes)) = rust_raw_string_prefix(segment, i)
                    && left_ident_boundary(segment, i)
                {
                    match find_raw_string_close(segment, content_start, hashes) {
                        Some((_, after_end)) => i = after_end,
                        None => return LineStringState::Raw(hashes),
                    }
                } else {
                    i = next_char_boundary(segment, i);
                }
            }
        }
    }
    LineStringState::Code
}

/// Python string-literal line state used by the multiline string mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PythonStringState {
    /// Outside any string literal.
    Code,
    /// Inside a triple-quoted string with this quote byte (`"` or `'`).
    Triple(u8),
    /// Inside a same-line quoted string continued by a trailing backslash
    /// (or otherwise unterminated) with this quote byte.
    Single(u8),
}

/// Mask lines that are inside or continue a multiline Python string on top of
/// the fail-closed [`strip_comments`] output. Tracks triple-quoted strings
/// (`"""..."""`, `'''...'''`, including docstrings) and backslash-continued
/// single/double-quoted strings, seeded with state computed from the full file
/// lines before the span. Continuation/content/closing lines (and opener lines
/// of unclosed multiline strings) are blanked fail-closed.
fn mask_multiline_python_strings(
    stripped: &str,
    original: &str,
    initial_state: PythonStringState,
) -> String {
    let original_lines: Vec<&str> = original.lines().collect();
    let stripped_lines: Vec<&str> = stripped.lines().collect();
    let mut state = initial_state;
    let mut out = Vec::with_capacity(stripped_lines.len());
    for (idx, line) in stripped_lines.iter().enumerate() {
        let original_line = original_lines.get(idx).copied().unwrap_or("");
        let (new_state, masked) = scan_python_string_line_state(original_line, state);
        state = new_state;
        if masked {
            out.push(String::new());
        } else {
            out.push((*line).to_owned());
        }
    }
    out.join("\n")
}

/// Compute the Python string-literal state entering 1-based `start_line` of
/// `full_text` by scanning every full-file line before the cited span.
fn python_line_state_before(full_text: &str, start_line: u32) -> PythonStringState {
    let mut state = PythonStringState::Code;
    let lines_before = start_line.saturating_sub(1) as usize;
    for line in full_text.lines().take(lines_before) {
        state = scan_python_string_line_state(line, state).0;
    }
    state
}

/// Advance the Python string-literal state across one original (unstripped)
/// line and report whether the line must be masked.
fn scan_python_string_line_state(
    line: &str,
    entering: PythonStringState,
) -> (PythonStringState, bool) {
    match entering {
        PythonStringState::Code => {
            let state = scan_python_code_segment(line);
            let masked = state != PythonStringState::Code;
            (state, masked)
        }
        PythonStringState::Triple(quote) => match find_python_triple_close(line, quote) {
            Some(after) => (scan_python_code_segment(&line[after..]), true),
            None => (PythonStringState::Triple(quote), true),
        },
        PythonStringState::Single(quote) => match find_python_quote_close(line, quote) {
            Some(after) => (scan_python_code_segment(&line[after..]), true),
            None => (PythonStringState::Single(quote), true),
        },
    }
}

/// Scan a Python code segment (not starting inside a string literal) for
/// string literals and `#` comments, returning the string state at the end.
fn scan_python_code_segment(segment: &str) -> PythonStringState {
    let bytes = segment.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'#' => return PythonStringState::Code,
            quote @ (b'"' | b'\'') => {
                if bytes.get(i + 1) == Some(&quote) && bytes.get(i + 2) == Some(&quote) {
                    match closing_python_triple_quote_on_line(segment, i + 3, quote) {
                        Some(close) => i = close + 3,
                        None => return PythonStringState::Triple(quote),
                    }
                } else {
                    match closing_python_quote_on_line(segment, i + 1, quote) {
                        Some(close) => i = close + 1,
                        None => return PythonStringState::Single(quote),
                    }
                }
            }
            _ => i = next_char_boundary(segment, i),
        }
    }
    PythonStringState::Code
}

/// Closing triple-quote index on the same line as `content_start`, honoring
/// backslash escapes; `None` if the triple string continues past this line.
fn closing_python_triple_quote_on_line(
    text: &str,
    content_start: usize,
    quote: u8,
) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut j = content_start;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => {
                if j + 1 >= bytes.len() || bytes[j + 1] == b'\n' {
                    return None;
                }
                j += 2;
            }
            b'\n' => return None,
            byte if byte == quote => {
                if bytes.get(j + 1) == Some(&quote) && bytes.get(j + 2) == Some(&quote) {
                    return Some(j);
                }
                j += 1;
            }
            _ => j += 1,
        }
    }
    None
}

/// Index just after the closing triple quote on a continuation line, or `None`.
fn find_python_triple_close(line: &str, quote: u8) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut j = 0;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => {
                if j + 1 >= bytes.len() {
                    return None;
                }
                j += 2;
            }
            byte if byte == quote => {
                if bytes.get(j + 1) == Some(&quote) && bytes.get(j + 2) == Some(&quote) {
                    return Some(j + 3);
                }
                j += 1;
            }
            _ => j += 1,
        }
    }
    None
}

/// Index just after the closing quote on a continued single/double-quoted
/// string line, or `None` if it continues.
fn find_python_quote_close(line: &str, quote: u8) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut j = 0;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => {
                if j + 1 >= bytes.len() {
                    return None;
                }
                j += 2;
            }
            byte if byte == quote => return Some(j + 1),
            _ => j += 1,
        }
    }
    None
}

/// Strip the first comment marker from a single line; see [`strip_comments`].
fn strip_line(line: &str, is_rust: bool) -> &str {
    if is_rust {
        let trimmed = line.trim_start();
        let leading = line.len() - trimmed.len();
        if let Some(attr_len) = rust_attribute_len(trimmed) {
            let after = &line[leading + attr_len..];
            let rest_len = earliest_marker(after).unwrap_or(after.len());
            return line[..leading + attr_len + rest_len].trim_ascii_end();
        }
    }
    match earliest_marker(line) {
        Some(cut) => line[..cut].trim_ascii_end(),
        None => line,
    }
}

/// Byte index of the earliest `//` or `#` in `text`, if any.
fn earliest_marker(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'#' => return Some(i),
            b'/' if bytes.get(i + 1) == Some(&b'/') => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// Byte length of a bracket-balanced Rust `serde` attribute (`#[serde(...)]`
/// or `#![serde(...)]`) at the very start of `text`, or `None` otherwise.
///
/// Returns `None` when `text` does not start with a `serde` attribute, when
/// the attribute is not closed on this line, when a double-quoted string
/// inside it is unterminated, or when any comment marker (`//`, `/*`, `#`)
/// appears outside a double-quoted string — all of which make the caller
/// strip at the leading `#` (fail closed).
///
/// Double-quoted strings inside the attribute are skipped (honoring `\`
/// escapes) so `]` or markers inside `#[serde(rename = "a]b")]` do not close
/// the attribute early. Only `serde` attributes are preserved: non-`serde`
/// attributes (`#[doc = "..."]`, `#[allow(...)]`, `#[derive(...)]`) are
/// treated like comments so their text cannot pass as an anchor.
fn rust_attribute_len(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = if bytes.starts_with(b"#[serde(") {
        b"#[serde(".len()
    } else if bytes.starts_with(b"#![serde(") {
        b"#![serde(".len()
    } else {
        return None;
    };
    let mut depth = 1usize;
    let mut in_string = false;
    while i < bytes.len() {
        let byte = bytes[i];
        if in_string {
            if byte == b'\\' {
                i += 2;
                continue;
            }
            if byte == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match byte {
            b'"' => in_string = true,
            // Any comment marker outside a string disqualifies the attribute.
            b'#' => return None,
            b'/' if matches!(bytes.get(i + 1), Some(b'/' | b'*')) => return None,
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Verify citation-gate rules 2 and 3 (line range, span cap, snippet match)
/// against already-loaded file bytes, without a rule-5 element anchor.
///
/// `file_exists` and `anchor_matches` are reported as `true` (the caller has
/// already established that the file exists, and no anchor predicate is
/// evaluated). The snippet comparison uses the same normalization contract as
/// [`CitationReader::verify_citation`]. This is the in-memory counterpart of
/// the filesystem reader for callers that read content from git objects.
#[must_use]
pub fn verify_citation_content(citation: &Citation, content: &[u8]) -> CitationCheck {
    verify_citation_content_with_options(citation, content, MAX_SPAN_LINE_DIFF, false)
}

/// In-memory citation verification with explicit span and indentation policy.
/// `max_span_line_diff == 0` disables the span cap. `ignore_indent` additionally
/// strips leading ASCII whitespace from every file and snippet line.
#[must_use]
pub fn verify_citation_content_with_options(
    citation: &Citation,
    content: &[u8],
    max_span_line_diff: u32,
    ignore_indent: bool,
) -> CitationCheck {
    let normalized = normalized_lines(content);
    match check_range_and_snippet_with_options(
        citation,
        &normalized,
        true,
        max_span_line_diff,
        ignore_indent,
    ) {
        Ok(()) => CitationCheck {
            facts: CitationFacts {
                file_exists: true,
                range_valid: true,
                span_within_cap: true,
                snippet_matches: true,
                anchor_matches: true,
            },
            failure: None,
        },
        Err(check) => check,
    }
}

/// Verify only location and span policy for a symbol-only claim.
#[must_use]
pub fn verify_citation_location_with_options(
    citation: &Citation,
    content: &[u8],
    max_span_line_diff: u32,
) -> CitationCheck {
    let normalized = normalized_lines(content);
    match check_range_and_snippet_with_options(
        citation,
        &normalized,
        false,
        max_span_line_diff,
        false,
    ) {
        Ok(()) => CitationCheck {
            facts: CitationFacts {
                file_exists: true,
                range_valid: true,
                span_within_cap: true,
                snippet_matches: true,
                anchor_matches: true,
            },
            failure: None,
        },
        Err(check) => check,
    }
}

/// Find matching spans in `content` where this citation's exact normalized
/// snippet text still appears.
///
/// This is the in-memory counterpart of [`CitationReader::relocate_citation`]
/// for callers that already hold the file bytes (for example a git blob).
/// The exact cited range is excluded, but a same-start span with a corrected
/// `end_line` is reported when only the cited end was wrong. Candidates are
/// returned nearest-first relative to the original `start_line`, then by
/// ascending line. A snippet wider than the citation gate's span cap or a
/// missing/empty file yields no candidates.
#[must_use]
pub fn relocate_citation_content(citation: &Citation, content: &[u8]) -> Vec<Citation> {
    relocate_citation_content_with_options(citation, content, MAX_SPAN_LINE_DIFF, false)
}

/// Relocation with explicit span and leading-indentation policy.
#[must_use]
pub fn relocate_citation_content_with_options(
    citation: &Citation,
    content: &[u8],
    max_span_line_diff: u32,
    ignore_indent: bool,
) -> Vec<Citation> {
    let normalized = normalized_lines(content);
    relocate_in_lines(citation, &normalized, max_span_line_diff, ignore_indent)
}

/// Normalize file content into lines once for repeated snippet searches.
///
/// Uses the same normalization as snippet comparison: split on `\n`, drop the
/// extra empty line from a final line ending, and trim trailing ASCII
/// whitespace.
#[must_use]
pub(crate) fn normalized_content_lines(content: &[u8]) -> Vec<&[u8]> {
    normalized_lines(content)
}

/// Normalize a snippet into owned lines once for repeated cross-file searches.
///
/// The returned lines are already trailing-whitespace trimmed; leading
/// whitespace is left in place and handled by `ignore_indent` at match time.
#[must_use]
pub(crate) fn normalized_snippet_lines(snippet: &str) -> Vec<Vec<u8>> {
    normalized_lines(snippet.as_bytes())
        .into_iter()
        .map(<[u8]>::to_vec)
        .collect()
}

/// Whether a snippet is longer than the span cap allows (zero: no cap), so
/// that no search looks for it.
#[must_use]
pub(crate) fn snippet_exceeds_span_cap<L>(snippet_lines: &[L], max_span_line_diff: u32) -> bool {
    let span_diff = u32::try_from(snippet_lines.len().saturating_sub(1)).unwrap_or(u32::MAX);
    max_span_line_diff != 0 && span_diff > max_span_line_diff
}

/// Find every matching span in pre-normalized `file_lines` for pre-normalized
/// `snippet_lines`, sorted by ascending start line and including the cited
/// range itself.
///
/// This is the allocation-free-per-file counterpart of
/// [`citation_content_spans_with_options`] used by
/// `verify-citations --relocate-across-files` so each tree blob is normalized
/// once and each claim's snippet lines are normalized once.
#[must_use]
pub(crate) fn citation_spans_in_normalized_lines(
    file_lines: &[&[u8]],
    snippet_lines: &[Vec<u8>],
    max_span_line_diff: u32,
    ignore_indent: bool,
) -> Vec<(u32, u32)> {
    if snippet_lines.is_empty() || snippet_lines.len() > file_lines.len() {
        return Vec::new();
    }
    let span_lines = snippet_lines.len();
    if snippet_exceeds_span_cap(snippet_lines, max_span_line_diff) {
        return Vec::new();
    }
    (0..=file_lines.len() - span_lines)
        .filter(|start| {
            file_lines[*start..*start + span_lines]
                .iter()
                .zip(snippet_lines)
                .all(|(file, snippet)| {
                    if ignore_indent {
                        file.trim_ascii_start() == snippet.trim_ascii_start()
                    } else {
                        *file == snippet.as_slice()
                    }
                })
        })
        .map(|start| {
            let start_line = u32::try_from(start + 1).unwrap_or(u32::MAX);
            let end_line = start_line
                .saturating_add(u32::try_from(span_lines.saturating_sub(1)).unwrap_or(u32::MAX));
            (start_line, end_line)
        })
        .collect()
}

/// Find every matching span in `content` for this citation's exact normalized
/// snippet, sorted by ascending start line and including the cited range
/// itself.
///
/// This is used by `verify-citations --relocate-across-files` to search other
/// files at a commit. It applies the same snippet normalization, `--max-span`
/// cap, and `--ignore-indent` policy as [`relocate_citation_content_with_options`],
/// but does not exclude the cited range because the match is in another file.
/// An empty snippet, an empty file, or a snippet wider than the span cap yields
/// no spans.
#[must_use]
pub fn citation_content_spans_with_options(
    citation: &Citation,
    content: &[u8],
    max_span_line_diff: u32,
    ignore_indent: bool,
) -> Vec<(u32, u32)> {
    let normalized = normalized_lines(content);
    let snippet_lines = normalized_snippet_lines(&citation.snippet);
    citation_spans_in_normalized_lines(
        &normalized,
        &snippet_lines,
        max_span_line_diff,
        ignore_indent,
    )
}

/// Shared relocation scan over normalized lines.
fn relocate_in_lines(
    citation: &Citation,
    file_lines: &[&[u8]],
    max_span_line_diff: u32,
    ignore_indent: bool,
) -> Vec<Citation> {
    let snippet_lines = normalized_lines(citation.snippet.as_bytes());
    if snippet_lines.is_empty() || snippet_lines.len() > file_lines.len() {
        return Vec::new();
    }
    let span_lines = snippet_lines.len();
    if snippet_exceeds_span_cap(&snippet_lines, max_span_line_diff) {
        return Vec::new();
    }
    let mut starts: Vec<u32> = (0..=file_lines.len() - span_lines)
        .filter(|start| {
            lines_match(
                &file_lines[*start..*start + span_lines],
                &snippet_lines,
                ignore_indent,
            )
        })
        .map(|start| u32::try_from(start + 1).unwrap_or(u32::MAX))
        .collect();
    let original = citation.start_line;
    starts.sort_by_key(|start| (start.abs_diff(original), *start));
    starts
        .into_iter()
        .filter(|start| {
            *start != citation.start_line
                || u32::try_from(span_lines).map_or(true, |len| {
                    citation.end_line != citation.start_line.saturating_add(len - 1)
                })
        })
        .map(|start| Citation {
            file: citation.file.clone(),
            start_line: start,
            end_line: start.saturating_add(span_lines as u32 - 1),
            snippet: citation.snippet.clone(),
        })
        .collect()
}

/// Check rules 2 and 3 against normalized file lines.
///
/// Returns `Ok(())` when the range, span cap, and (when requested) snippet
/// match hold, or the failed [`CitationCheck`] on failure. The caller computes
/// the rule-5 anchor over the cited span.
fn check_range_and_snippet(
    citation: &Citation,
    file_lines: &[&[u8]],
    verify_snippet: bool,
) -> Result<(), CitationCheck> {
    check_range_and_snippet_with_options(
        citation,
        file_lines,
        verify_snippet,
        MAX_SPAN_LINE_DIFF,
        false,
    )
}

fn check_range_and_snippet_with_options(
    citation: &Citation,
    file_lines: &[&[u8]],
    verify_snippet: bool,
    max_span_line_diff: u32,
    ignore_indent: bool,
) -> Result<(), CitationCheck> {
    let total_lines = file_lines.len();
    let start = citation.start_line;
    let end = citation.end_line;
    let range_valid = start >= 1 && end >= start && end as usize <= total_lines;
    let span_within_cap =
        end >= start && (max_span_line_diff == 0 || end - start <= max_span_line_diff);

    if !range_valid {
        return Err(CitationCheck {
            facts: CitationFacts {
                file_exists: true,
                range_valid: false,
                span_within_cap,
                snippet_matches: false,
                anchor_matches: false,
            },
            failure: Some(CitationFailure::RangeInvalid {
                start_line: start,
                end_line: end,
                total_lines,
            }),
        });
    }
    if !span_within_cap {
        return Err(CitationCheck {
            facts: CitationFacts {
                file_exists: true,
                range_valid: true,
                span_within_cap: false,
                snippet_matches: false,
                anchor_matches: false,
            },
            failure: Some(CitationFailure::SpanTooWide {
                start_line: start,
                end_line: end,
                diff: end - start,
            }),
        });
    }
    let span = &file_lines[(start - 1) as usize..end as usize];
    if verify_snippet {
        let snippet_lines = normalized_lines(citation.snippet.as_bytes());
        if !lines_match(span, &snippet_lines, ignore_indent) {
            return Err(CitationCheck {
                facts: CitationFacts {
                    file_exists: true,
                    range_valid: true,
                    span_within_cap: true,
                    snippet_matches: false,
                    anchor_matches: false,
                },
                failure: Some(CitationFailure::SnippetMismatch {
                    start_line: start,
                    end_line: end,
                }),
            });
        }
    }
    Ok(())
}

fn lines_match(file_lines: &[&[u8]], snippet_lines: &[&[u8]], ignore_indent: bool) -> bool {
    file_lines.len() == snippet_lines.len()
        && file_lines.iter().zip(snippet_lines).all(|(file, snippet)| {
            if ignore_indent {
                file.trim_ascii_start() == snippet.trim_ascii_start()
            } else {
                file == snippet
            }
        })
}

/// Split content into normalized lines for snippet comparison (rule 3);
/// see the module-level normalization contract.
///
/// Empty content has zero lines.
fn normalized_lines(content: &[u8]) -> Vec<&[u8]> {
    if content.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<&[u8]> = content.split(|byte| *byte == b'\n').collect();
    // A final line ending does not create an extra empty line.
    if content.ends_with(b"\n") {
        lines.pop();
    }
    lines.iter().map(|line| line.trim_ascii_end()).collect()
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use tempfile::tempdir;

    use super::*;
    use crate::core::citation::{SourceKind, VerifyResult, verify_element};
    use crate::core::evidence::{ElementKind, Evidence};
    use crate::core::fragment::description_evidence;

    #[test]
    fn citations_of_one_file_share_its_scan() {
        let dir = tempdir().expect("tempdir");
        let source = "/* it's */\nString label;\nString s = \"\"\"\nlabel\n\"\"\";\n// label\n";
        fs::write(dir.path().join("Node.java"), source).expect("source");
        let reader = CitationReader::new(dir.path()).expect("reader");
        let check = |line: u32| {
            let citation = Citation {
                file: "Node.java".into(),
                start_line: line,
                end_line: line,
                snippet: source.lines().nth(line as usize - 1).expect("line").into(),
            };
            let accepts = |text: &str, language: AnchorLanguage| {
                identifier_anchor_matches_in(text, "label", language)
            };
            reader
                .check(&citation, Some(&accepts), true)
                .facts
                .anchor_matches
        };
        assert!(check(2));
        let cached = reader.load_source("Node.java").expect("cached");
        let scan = cached.scanned.get().expect("scanned").as_ptr();
        assert!(!check(1) && !check(4) && !check(6));
        assert_eq!(cached.scanned.get().expect("scanned").as_ptr(), scan);
        for start in 1..=6 {
            for end in start..=6 {
                assert_eq!(
                    cached.anchor_text(start, end),
                    anchor_text_for_span(Path::new("Node.java"), source, start, end)
                );
            }
        }
    }

    /// Four-line sample used by most range and snippet tests.
    const SAMPLE: &str = "fn handler() {\n    let mode = \"fast\";\n    Json(mode)\n}\n";

    fn repo_with_file(relative: &str, contents: &str) -> (tempfile::TempDir, CitationReader) {
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join(relative);
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(&file, contents).expect("write file");
        let reader = CitationReader::new(dir.path()).expect("new reader");
        (dir, reader)
    }

    fn cite(file: &str, start: u32, end: u32, snippet: &str) -> Citation {
        Citation {
            file: file.to_owned(),
            start_line: start,
            end_line: end,
            snippet: snippet.to_owned(),
        }
    }

    fn all_true() -> CitationFacts {
        CitationFacts {
            file_exists: true,
            range_valid: true,
            span_within_cap: true,
            snippet_matches: true,
            anchor_matches: true,
        }
    }

    fn strip_rs(source: &str) -> String {
        strip_comments(source, true)
    }

    fn strip_py(source: &str) -> String {
        strip_comments(source, false)
    }

    // ------------------------------------------------------------------
    // Rule 1: repo confinement.
    // ------------------------------------------------------------------

    #[test]
    fn new_canonicalizes_repo_root() {
        let (dir, reader) = repo_with_file("main.rs", SAMPLE);
        let expected = fs::canonicalize(dir.path()).expect("canonicalize repo root");
        assert_eq!(reader.repo_root(), expected.as_path());
    }

    #[test]
    fn new_rejects_missing_repo_root() {
        let dir = tempdir().expect("tempdir");
        let missing = dir.path().join("nope");
        assert!(matches!(
            CitationReader::new(&missing),
            Err(CitationError::RepoRootInvalid { .. })
        ));
    }

    #[test]
    fn new_rejects_non_directory_repo_root() {
        let (dir, _reader) = repo_with_file("main.rs", SAMPLE);
        assert!(matches!(
            CitationReader::new(dir.path().join("main.rs")),
            Err(CitationError::RepoRootNotDirectory { .. })
        ));
    }

    #[test]
    fn absolute_path_rejected() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let check = reader.verify_facts(&cite("/etc/passwd", 1, 1, "root:x:0:0"));
        assert!(!check.facts.file_exists);
        assert_eq!(
            check.failure,
            Some(CitationFailure::AbsolutePath {
                cited: "/etc/passwd".to_owned()
            })
        );
        assert_eq!(check.drop_reason(), Some(DropReason::FileMissing));
    }

    #[test]
    fn parent_traversal_rejected() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        for cited in ["../secret.rs", "src/../main.rs", "a/b/../../c.rs"] {
            let check = reader.verify_facts(&cite(cited, 1, 1, "fn handler() {"));
            assert!(!check.facts.file_exists, "cited = {cited}");
            assert_eq!(
                check.failure,
                Some(CitationFailure::ParentTraversal {
                    cited: cited.to_owned()
                }),
                "cited = {cited}"
            );
        }
    }

    #[test]
    fn missing_file_is_file_missing() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let check = reader.verify_facts(&cite("gone.rs", 1, 1, "anything"));
        assert!(!check.facts.file_exists);
        assert_eq!(
            check.failure,
            Some(CitationFailure::FileMissing {
                cited: "gone.rs".to_owned()
            })
        );
        assert_eq!(check.drop_reason(), Some(DropReason::FileMissing));
    }

    #[test]
    fn directory_is_not_a_regular_file() {
        let (_dir, reader) = repo_with_file("sub/nested.rs", SAMPLE);
        let check = reader.verify_facts(&cite("sub", 1, 1, "anything"));
        assert!(!check.facts.file_exists);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::NotARegularFile { .. })
        ));
    }

    #[test]
    fn empty_file_string_is_not_a_regular_file() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        // The empty path joins to the repo root directory itself.
        let check = reader.verify_facts(&cite("", 1, 1, "anything"));
        assert!(!check.facts.file_exists);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::NotARegularFile { .. })
        ));
        assert_eq!(check.drop_reason(), Some(DropReason::FileMissing));
    }

    #[test]
    fn dot_prefixed_relative_path_accepted() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let check = reader.verify_facts(&cite("./main.rs", 1, 1, "fn handler() {"));
        assert_eq!(check.facts, all_true());
        assert_eq!(check.failure, None);
    }

    #[test]
    #[cfg(unix)]
    fn escaping_symlink_rejected() {
        let parent = tempdir().expect("tempdir");
        let repo = parent.path().join("repo");
        fs::create_dir_all(&repo).expect("create repo");
        fs::write(parent.path().join("secret.rs"), "secret\n").expect("write secret");
        std::os::unix::fs::symlink("../secret.rs", repo.join("alias.rs")).expect("symlink");
        let reader = CitationReader::new(&repo).expect("new reader");

        let check = reader.verify_facts(&cite("alias.rs", 1, 1, "secret"));
        assert!(!check.facts.file_exists);
        assert_eq!(
            check.failure,
            Some(CitationFailure::EscapingSymlink {
                cited: "alias.rs".to_owned(),
                resolved: fs::canonicalize(parent.path().join("secret.rs")).expect("canonical")
            })
        );
        assert_eq!(check.drop_reason(), Some(DropReason::FileMissing));
    }

    #[test]
    #[cfg(unix)]
    fn in_repo_symlink_accepted() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        std::os::unix::fs::symlink("main.rs", _dir.path().join("alias.rs")).expect("symlink");

        let snippet = "fn handler() {\n    let mode = \"fast\";\n    Json(mode)\n}";
        let check = reader.verify_facts(&cite("alias.rs", 1, 4, snippet));
        assert_eq!(check.facts, all_true());
        assert_eq!(check.failure, None);
    }

    #[test]
    #[cfg(unix)]
    fn in_repo_symlinked_directory_accepted() {
        let (_dir, reader) = repo_with_file("real/nested.rs", SAMPLE);
        std::os::unix::fs::symlink("real", _dir.path().join("link")).expect("symlink");

        let check = reader.verify_facts(&cite("link/nested.rs", 1, 1, "fn handler() {"));
        assert_eq!(check.facts, all_true());
        assert_eq!(check.failure, None);
    }

    #[test]
    #[cfg(unix)]
    fn dangling_symlink_is_file_missing() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        std::os::unix::fs::symlink("gone.rs", _dir.path().join("dangling.rs")).expect("symlink");

        let check = reader.verify_facts(&cite("dangling.rs", 1, 1, "anything"));
        assert!(!check.facts.file_exists);
        assert_eq!(
            check.failure,
            Some(CitationFailure::FileMissing {
                cited: "dangling.rs".to_owned()
            })
        );
    }

    #[test]
    #[cfg(unix)]
    fn multi_hop_in_repo_symlink_chain_accepted() {
        let (_dir, reader) = repo_with_file("real.rs", SAMPLE);
        let root = _dir.path();
        std::os::unix::fs::symlink("real.rs", root.join("hop2.rs")).expect("symlink hop2");
        std::os::unix::fs::symlink("hop2.rs", root.join("hop1.rs")).expect("symlink hop1");

        let check = reader.verify_facts(&cite("hop1.rs", 1, 1, "fn handler() {"));
        assert_eq!(check.facts, all_true());
        assert_eq!(check.failure, None);
    }

    #[test]
    #[cfg(unix)]
    fn multi_hop_escaping_symlink_chain_rejected() {
        let parent = tempdir().expect("tempdir");
        let repo = parent.path().join("repo");
        fs::create_dir_all(&repo).expect("create repo");
        fs::write(parent.path().join("secret.rs"), "secret\n").expect("write secret");
        std::os::unix::fs::symlink("../secret.rs", repo.join("hop2.rs")).expect("symlink hop2");
        std::os::unix::fs::symlink("hop2.rs", repo.join("hop1.rs")).expect("symlink hop1");
        let reader = CitationReader::new(&repo).expect("new reader");

        let check = reader.verify_facts(&cite("hop1.rs", 1, 1, "secret"));
        assert!(!check.facts.file_exists);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::EscapingSymlink { .. })
        ));
        assert_eq!(check.drop_reason(), Some(DropReason::FileMissing));
    }

    #[test]
    #[cfg(unix)]
    fn symlink_loop_is_file_missing() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let root = _dir.path();
        std::os::unix::fs::symlink("loop_b.rs", root.join("loop_a.rs")).expect("symlink a");
        std::os::unix::fs::symlink("loop_a.rs", root.join("loop_b.rs")).expect("symlink b");

        let check = reader.verify_facts(&cite("loop_a.rs", 1, 1, "anything"));
        assert!(!check.facts.file_exists);
        assert_eq!(
            check.failure,
            Some(CitationFailure::FileMissing {
                cited: "loop_a.rs".to_owned()
            })
        );
        assert_eq!(check.drop_reason(), Some(DropReason::FileMissing));
    }

    #[test]
    #[cfg(unix)]
    fn unreadable_file_fails_closed_and_agrees_with_core() {
        use std::os::unix::fs::PermissionsExt;

        let (_dir, reader) = repo_with_file("locked.rs", SAMPLE);
        let path = _dir.path().join("locked.rs");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).expect("chmod 000");
        // Root ignores permission bits; skip the assertion in that case.
        if fs::read(&path).is_ok() {
            return;
        }

        let check = reader.verify_facts(&cite("locked.rs", 1, 1, "fn handler() {"));
        assert!(!check.facts.file_exists);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::UnreadableFile {
                kind: ErrorKind::PermissionDenied,
                ..
            })
        ));
        let reason = check.drop_reason();
        assert_eq!(reason, Some(DropReason::FileMissing));
        assert_eq!(
            verify_element(SourceKind::LlmDraft, check.facts),
            VerifyResult::Dropped(DropReason::FileMissing)
        );
        // Failure detail and core gate agree (debug_assert in drop_reason).
        assert_eq!(
            check.failure.as_ref().map(CitationFailure::drop_reason),
            reason
        );
    }

    // ------------------------------------------------------------------
    // Rule 2: line range and anti-gaming span cap.
    // ------------------------------------------------------------------

    #[test]
    fn valid_citation_passes_rules_1_to_4() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let snippet = "fn handler() {\n    let mode = \"fast\";\n    Json(mode)\n}";
        let check = reader.verify_facts(&cite("main.rs", 1, 4, snippet));
        assert_eq!(check.facts, all_true());
        assert_eq!(check.failure, None);
        assert!(check.passed());
        assert_eq!(check.drop_reason(), None);
    }

    #[test]
    fn start_line_zero_rejected() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let check = reader.verify_facts(&cite("main.rs", 0, 1, "fn handler() {"));
        assert!(check.facts.file_exists);
        assert!(!check.facts.range_valid);
        assert_eq!(
            check.failure,
            Some(CitationFailure::RangeInvalid {
                start_line: 0,
                end_line: 1,
                total_lines: 4,
            })
        );
    }

    #[test]
    fn start_after_end_rejected() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let check = reader.verify_facts(&cite("main.rs", 3, 2, "anything"));
        assert!(!check.facts.range_valid);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::RangeInvalid { total_lines: 4, .. })
        ));
    }

    #[test]
    fn end_beyond_total_lines_rejected() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let check = reader.verify_facts(&cite("main.rs", 1, 5, "anything"));
        assert!(!check.facts.range_valid);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::RangeInvalid {
                end_line: 5,
                total_lines: 4,
                ..
            })
        ));
        assert_eq!(check.drop_reason(), Some(DropReason::RangeInvalid));
    }

    #[test]
    fn empty_file_has_no_citable_lines() {
        let (_dir, reader) = repo_with_file("empty.rs", "");
        let check = reader.verify_facts(&cite("empty.rs", 1, 1, ""));
        assert!(check.facts.file_exists);
        assert!(!check.facts.range_valid);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::RangeInvalid { total_lines: 0, .. })
        ));
    }

    #[test]
    fn extreme_line_numbers_rejected_without_overflow() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        for (start, end) in [
            (u32::MAX, u32::MAX),
            (1, 0),
            (0, 0),
            (0, u32::MAX),
            (u32::MAX, 0),
        ] {
            let check = reader.verify_facts(&cite("main.rs", start, end, "anything"));
            assert!(!check.facts.range_valid, "range {start}..={end}");
            assert!(
                matches!(check.failure, Some(CitationFailure::RangeInvalid { .. })),
                "range {start}..={end}"
            );
            assert_eq!(
                check.drop_reason(),
                Some(DropReason::RangeInvalid),
                "range {start}..={end}"
            );
        }
    }

    #[test]
    fn span_diff_of_15_is_allowed() {
        let twenty_lines: String = (1..=20u32).map(|i| format!("L{i:02}\n")).collect();
        let (_dir, reader) = repo_with_file("big.rs", &twenty_lines);

        // Lines 5..=20: end - start = 15, exactly at the cap.
        let snippet: String = (5..=20u32)
            .map(|i| format!("L{i:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        let check = reader.verify_facts(&cite("big.rs", 5, 20, &snippet));
        assert_eq!(check.facts, all_true());
        assert_eq!(check.failure, None);

        // Lines 1..=16: also a diff of 15.
        let snippet: String = (1..=16u32)
            .map(|i| format!("L{i:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        let check = reader.verify_facts(&cite("big.rs", 1, 16, &snippet));
        assert_eq!(check.facts, all_true());
    }

    #[test]
    fn span_diff_of_16_is_rejected() {
        let twenty_lines: String = (1..=20u32).map(|i| format!("L{i:02}\n")).collect();
        let (_dir, reader) = repo_with_file("big.rs", &twenty_lines);

        let snippet: String = (1..=17u32)
            .map(|i| format!("L{i:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        let check = reader.verify_facts(&cite("big.rs", 1, 17, &snippet));
        assert!(check.facts.file_exists);
        assert!(check.facts.range_valid);
        assert!(!check.facts.span_within_cap);
        assert_eq!(
            check.failure,
            Some(CitationFailure::SpanTooWide {
                start_line: 1,
                end_line: 17,
                diff: 16,
            })
        );
        assert_eq!(check.drop_reason(), Some(DropReason::SpanTooWide));
    }

    #[test]
    fn span_cap_constant_matches_blueprint() {
        assert_eq!(MAX_SPAN_LINE_DIFF, 15);
    }

    // ------------------------------------------------------------------
    // Rule 3: snippet normalization.
    // ------------------------------------------------------------------

    #[test]
    fn trailing_whitespace_normalized() {
        let content = "fn a() {\n    let x = 1;   \n}\n";
        let (_dir, reader) = repo_with_file("main.rs", content);
        // Snippet omits the trailing spaces on line 2.
        let check = reader.verify_facts(&cite("main.rs", 1, 3, "fn a() {\n    let x = 1;\n}"));
        assert!(check.facts.snippet_matches);
        assert_eq!(check.failure, None);

        // Extra trailing whitespace in the snippet is also normalized away.
        let check =
            reader.verify_facts(&cite("main.rs", 1, 3, "fn a() {\t\n    let x = 1;  \n}\t"));
        assert!(check.facts.snippet_matches);
    }

    #[test]
    fn crlf_file_matches_lf_snippet() {
        let content = "fn a() {\r\n    let x = 1;\r\n}\r\n";
        let (_dir, reader) = repo_with_file("main.rs", content);
        let check = reader.verify_facts(&cite("main.rs", 1, 3, "fn a() {\n    let x = 1;\n}"));
        assert_eq!(check.facts, all_true());
    }

    #[test]
    fn snippet_final_newline_is_optional() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let with = "fn handler() {\n    let mode = \"fast\";\n    Json(mode)\n}\n";
        let without = "fn handler() {\n    let mode = \"fast\";\n    Json(mode)\n}";
        for snippet in [with, without] {
            let check = reader.verify_facts(&cite("main.rs", 1, 4, snippet));
            assert!(check.facts.snippet_matches, "snippet = {snippet:?}");
        }
    }

    #[test]
    fn trailing_blank_line_in_snippet_is_strict() {
        let (_dir, reader) = repo_with_file("main.rs", "one\n\ntwo\n");
        // "one\n\n" cites lines 1..=2 (line 2 is blank) and must match.
        let check = reader.verify_facts(&cite("main.rs", 1, 2, "one\n\n"));
        assert!(check.facts.snippet_matches);

        // "one\n" cites only line 1 and must NOT match a two-line span.
        let check = reader.verify_facts(&cite("main.rs", 1, 2, "one\n"));
        assert!(!check.facts.snippet_matches);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::SnippetMismatch {
                start_line: 1,
                end_line: 2,
            })
        ));
    }

    #[test]
    fn snippet_mismatch_reported() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let check =
            reader.verify_facts(&cite("main.rs", 1, 4, "fn handler() {\n    Json(mode)\n}"));
        assert!(check.facts.file_exists);
        assert!(check.facts.range_valid);
        assert!(check.facts.span_within_cap);
        assert!(!check.facts.snippet_matches);
        assert_eq!(check.drop_reason(), Some(DropReason::SnippetMismatch));
    }

    #[test]
    fn empty_snippet_never_matches() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let check = reader.verify_facts(&cite("main.rs", 1, 1, ""));
        assert!(!check.facts.snippet_matches);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::SnippetMismatch { .. })
        ));
    }

    #[test]
    fn non_utf8_file_valid_span_still_matches() {
        let dir = tempdir().expect("tempdir");
        fs::write(dir.path().join("blob.rs"), b"let a = 1;\n\xFF\xFE\xFD\n").expect("write bytes");
        let reader = CitationReader::new(dir.path()).expect("new reader");

        // Reading is byte-oriented, so a UTF-8 span in a non-UTF-8 file works.
        let check = reader.verify_facts(&cite("blob.rs", 1, 1, "let a = 1;"));
        assert_eq!(check.facts, all_true());
        assert_eq!(check.failure, None);

        // A span containing invalid UTF-8 can never match a UTF-8 snippet,
        // and must fail cleanly rather than panic.
        let check = reader.verify_facts(&cite("blob.rs", 2, 2, "\u{FFFD}\u{FFFD}\u{FFFD}"));
        assert!(check.facts.file_exists);
        assert!(check.facts.range_valid);
        assert!(!check.facts.snippet_matches);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::SnippetMismatch {
                start_line: 2,
                end_line: 2,
            })
        ));
    }

    // ------------------------------------------------------------------
    // Rule 4: comment stripping.
    // ------------------------------------------------------------------

    #[test]
    fn is_rust_path_checks_extension() {
        assert!(is_rust_path(Path::new("src/main.rs")));
        assert!(!is_rust_path(Path::new("view.py")));
        assert!(!is_rust_path(Path::new("Makefile")));
        assert!(!is_rust_path(Path::new("src/main.RS")));
    }

    #[test]
    fn slash_comments_stripped() {
        assert_eq!(strip_rs("let x = 1; // trailing"), "let x = 1;");
        assert_eq!(strip_rs("// whole line"), "");
        assert_eq!(strip_rs("/// doc comment"), "");
        assert_eq!(strip_rs("//! inner doc"), "");
        // A single slash (division) is not a comment marker.
        assert_eq!(strip_rs("let y = a / b;"), "let y = a / b;");
    }

    #[test]
    fn hash_comments_stripped() {
        assert_eq!(strip_py("count = 1  # python comment"), "count = 1");
        assert_eq!(strip_py("# whole line"), "");
        assert_eq!(strip_py("#!/usr/bin/env python3"), "");
    }

    #[test]
    fn serde_attributes_preserved() {
        assert_eq!(
            strip_rs("#[serde(rename = \"runSummary\")]"),
            "#[serde(rename = \"runSummary\")]"
        );
        assert_eq!(strip_rs("#[serde(default)]"), "#[serde(default)]");
        // Indented line-leading attribute, with a later comment cut.
        assert_eq!(
            strip_rs("    #[serde(rename = \"runSummary\")] // comment"),
            "    #[serde(rename = \"runSummary\")]"
        );
        // Inner serde attribute form.
        assert_eq!(
            strip_rs("#![serde(rename = \"runSummary\")]"),
            "#![serde(rename = \"runSummary\")]"
        );
        // A `]` inside an attribute string does not close the attribute.
        assert_eq!(
            strip_rs("#[serde(rename = \"a]b\")]"),
            "#[serde(rename = \"a]b\")]"
        );
        // Markers inside an attribute string are string content.
        assert_eq!(
            strip_rs("#[serde(rename = \"a//b\")]"),
            "#[serde(rename = \"a//b\")]"
        );
        // Code after the attribute is kept, later comments are cut.
        assert_eq!(
            strip_rs("#[serde(rename = \"x\")] struct X; // c"),
            "#[serde(rename = \"x\")] struct X;"
        );
    }

    #[test]
    fn non_serde_and_marker_attributes_fail_closed() {
        // Non-serde attributes are stripped like comments (including doc
        // attributes, so doc text cannot pass as an anchor).
        assert_eq!(strip_rs("#[derive(Serialize)]"), "");
        assert_eq!(strip_rs("#![allow(dead_code)] // note"), "");
        assert_eq!(strip_rs("#[doc = \"secret_field\"]"), "");
        assert_eq!(strip_rs("#[derive(Debug)] struct X; // c"), "");

        // Reviewer leak list: markers inside attributes must strip the line.
        assert_eq!(strip_rs("#[allow( // secret_field )]"), "");
        assert_eq!(strip_rs("#[allow(/* // secret_field */)]"), "");
        assert_eq!(strip_rs("#[allow(/* # secret_field */)]"), "");
        assert_eq!(strip_rs("#[foo( # secret_field )]"), "");
        assert_eq!(strip_rs("    #[allow( // secret_field )]"), "");

        // Same disqualification for a `serde` attribute: any marker outside
        // a string drops the line at its leading `#`.
        assert_eq!(strip_rs("#[serde( // secret_field )]"), "");
        assert_eq!(strip_rs("    #[serde( // secret_field )]"), "");
        assert_eq!(
            strip_rs("#[serde(rename = \"x\" /* // secret_field */)]"),
            ""
        );
        assert_eq!(
            strip_rs("#[serde(rename = \"x\" /* # secret_field */)]"),
            ""
        );
        assert_eq!(strip_rs("#[serde(rename = \"x\" # secret_field)]"), "");

        // Unbalanced (multi-line) attributes are stripped at the leading `#`.
        assert_eq!(strip_rs("#[serde("), "");
        assert_eq!(strip_rs("#[derive("), "");
        // Non-line-leading attributes are stripped at their `#`.
        assert_eq!(strip_rs("let x = 1; #[allow(dead_code)]"), "let x = 1;");
        // Mid-line `#[...]` cannot hide comment text.
        assert_eq!(strip_rs("x = 1  #[secret_field]"), "x = 1");
        assert_eq!(strip_rs("x = 1  #![secret_field]"), "x = 1");
    }

    #[test]
    fn python_never_preserves_rust_attributes() {
        assert_eq!(strip_py("#[secret_field]"), "");
        assert_eq!(strip_py("#![secret_field]"), "");
        assert_eq!(strip_py("x = 1  #[secret_field]"), "x = 1");
        assert_eq!(strip_py("x = 1  #![secret_field]"), "x = 1");
        // Even a line-leading `#[serde(...)]`-looking comment is a comment.
        assert_eq!(strip_py("#[serde(rename = \"secret_field\")]"), "");
    }

    #[test]
    fn string_literals_truncated_fail_closed() {
        // Markers inside string literals truncate the line (over-strip).
        assert_eq!(
            strip_rs("let url = \"https://example.com\"; // note"),
            "let url = \"https:"
        );
        assert_eq!(strip_rs("s = \"a # b\""), "s = \"a");
        // A single slash is not a marker, so the real comment is cut.
        assert_eq!(strip_rs("x = 'a / b' // trimmed to quote"), "x = 'a / b'");
        assert_eq!(
            strip_rs("let s = \"a \\\" b\"; // real comment"),
            "let s = \"a \\\" b\";"
        );
    }

    #[test]
    fn raw_strings_truncated_fail_closed() {
        assert_eq!(strip_rs("let raw = r#\"{\"k\": 1}\"#;"), "let raw = r");
        assert_eq!(strip_rs("br#\"k\"#;"), "br");
        assert_eq!(strip_rs("let r = r##\"a\"##; // c"), "let r = r");
        assert_eq!(strip_rs("let s = r#\"start"), "let s = r");
    }

    #[test]
    fn line_count_preserved() {
        let stripped = strip_rs("code\n// comment\nmore code\n");
        assert_eq!(stripped, "code\n\nmore code");
        assert_eq!(stripped.lines().count(), 3);
        assert_eq!(strip_rs(""), "");
    }

    #[test]
    fn char_literal_quote_does_not_hide_comment() {
        assert_eq!(strip_rs("let q = '\"'; // secret_field"), "let q = '\"';");
    }

    #[test]
    fn python_single_quoted_quote_does_not_hide_hash_comment() {
        assert_eq!(strip_py("quote = '\"'  # secret_field"), "quote = '\"'");
    }

    #[test]
    fn char_literal_containing_hash_over_strips() {
        // `#` inside `'#'` is still a marker, so the line is truncated before
        // it (fail closed, documented over-strip).
        assert_eq!(strip_rs("x = '#' # field"), "x = '");
    }

    #[test]
    fn single_quoted_literals_truncated_fail_closed() {
        // No marker inside these literals: the real comment is cut.
        assert_eq!(strip_rs("let nl = '\\n'; // c"), "let nl = '\\n';");
        assert_eq!(strip_rs("let q = '\\''; // c"), "let q = '\\'';");
        // URL `//` and `#` inside Python strings truncate (over-strip).
        assert_eq!(strip_py("url = 'https://x'  # note"), "url = 'https:");
        assert_eq!(
            strip_py("row = {'field_name': 1}  # note"),
            "row = {'field_name': 1}"
        );
    }

    #[test]
    fn rust_lifetimes_not_mistaken_for_strings() {
        assert_eq!(
            strip_rs("let r: &'static str = f(); // secret_field"),
            "let r: &'static str = f();"
        );
        assert_eq!(
            strip_rs("fn scope<'a, 'b>(x: &'a str) { // secret_field"),
            "fn scope<'a, 'b>(x: &'a str) {"
        );
        assert_eq!(
            strip_rs("fn two<'a>(x: &'a str, y: &'a str) -> &'a str { // secret"),
            "fn two<'a>(x: &'a str, y: &'a str) -> &'a str {"
        );
    }

    #[test]
    fn unterminated_quotes_fail_closed() {
        assert_eq!(strip_rs("let s = \"oops // secret_field"), "let s = \"oops");
        assert_eq!(strip_py("s = 'start of // secret_field"), "s = 'start of");
    }

    #[test]
    fn python_comment_with_hash_quote_stripped() {
        assert_eq!(strip_py("x = 1  #\"secret_field\""), "x = 1");
        assert_eq!(strip_py("x = 1  #'secret_field'"), "x = 1");
        assert_eq!(strip_py("x = 1  #'x' secret_field"), "x = 1");
        assert_eq!(strip_py("x = 1  # it's a comment"), "x = 1");
    }

    #[test]
    fn python_floor_division_over_strips_documented() {
        assert_eq!(strip_py("total = n // 2  # note"), "total = n");
        assert_eq!(strip_py("s = 'a // b'  # note"), "s = 'a");
    }

    #[test]
    fn single_quote_pseudo_pairs_across_comments_fail_closed() {
        assert_eq!(
            strip_rs("let r: &'a str = f(); // don't expose secret_field"),
            "let r: &'a str = f();"
        );
        assert_eq!(
            strip_rs("let c = 'x'; // don't expose secret_field"),
            "let c = 'x';"
        );
        assert_eq!(
            strip_py("row = {'field_name': 1}  # don't expose secret_field"),
            "row = {'field_name': 1}"
        );
        assert_eq!(
            strip_rs("let r: &'a str = f(); # don't expose secret_field"),
            "let r: &'a str = f();"
        );
    }

    #[test]
    fn latest_leak_regressions_fail_closed() {
        // Raw string ending in a backslash.
        assert_eq!(
            strip_rs("let path = r#\"C:\\\"#; // windows \"secret_field"),
            "let path = r"
        );
        // Ordinary string ending in a backslash.
        assert_eq!(
            strip_rs("let p = r\"C:\\\"; // windows \"secret_field"),
            "let p = r\"C:\\\";"
        );
        // Raw-string quote straddle.
        assert_eq!(
            strip_rs("let s = r#\"a\\\"#; // \"secret_field\""),
            "let s = r"
        );
        // Even-quote straddles across `//` and `#`.
        assert_eq!(strip_rs("x = \"oops // \"secret_field"), "x = \"oops");
        assert_eq!(strip_rs("x = \"a # \"secret_field"), "x = \"a");
        // `://` allowance with labels/apostrophe.
        assert_eq!(
            strip_rs("fn f() { 'a:// don't secret_field"),
            "fn f() { 'a:"
        );
        // `#[` / `#![` mid-line in Rust and line-leading in Python.
        assert_eq!(strip_rs("x = 1  #[secret_field]"), "x = 1");
        assert_eq!(strip_rs("x = 1  #![secret_field]"), "x = 1");
        assert_eq!(strip_py("#[secret_field]"), "");
    }

    // ------------------------------------------------------------------
    // Rule 5 extension point: verify_citation with an anchor predicate.
    // ------------------------------------------------------------------

    #[test]
    fn matching_anchor_keeps_citation() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let snippet = "fn handler() {\n    let mode = \"fast\";\n    Json(mode)\n}";
        let check = reader.verify_citation(&cite("main.rs", 1, 4, snippet), &|text| {
            text.contains("handler") && text.contains("Json")
        });
        assert_eq!(check.facts, all_true());
        assert_eq!(check.failure, None);
        assert_eq!(
            verify_element(SourceKind::LlmDraft, check.facts),
            VerifyResult::Kept(crate::core::evidence::Evidence::Cited)
        );
    }

    #[test]
    fn failing_anchor_drops_with_reason() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let check = reader.verify_citation(&cite("main.rs", 1, 1, "fn handler() {"), &|text| {
            text.contains("StatusCode::CREATED")
        });
        assert!(!check.facts.anchor_matches);
        assert_eq!(check.failure, Some(CitationFailure::AnchorMismatch));
        assert_eq!(check.drop_reason(), Some(DropReason::AnchorMismatch));
        assert_eq!(
            verify_element(SourceKind::LlmDraft, check.facts),
            VerifyResult::Dropped(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn no_snippet_mode_skips_text_comparison_but_keeps_range_and_anchor() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        // The snippet does not match the file text, but portable verification
        // has no snippet at all: only the range and the anchor are checked.
        let cited = cite("main.rs", 1, 2, "not the file text");
        let check = reader.verify_citation_without_snippet(
            &cited,
            Some(&|text, _language| text.contains("handler")),
        );
        assert!(check.facts.file_exists);
        assert!(check.facts.range_valid);
        assert!(check.facts.span_within_cap);
        assert!(check.facts.snippet_matches, "vacuously true: no snippet");
        assert!(check.facts.anchor_matches);
        assert_eq!(check.failure, None);

        let mismatched = reader.verify_citation_without_snippet(
            &cited,
            Some(&|text, _language| text.contains("StatusCode::CREATED")),
        );
        assert_eq!(mismatched.failure, Some(CitationFailure::AnchorMismatch));
        assert_eq!(mismatched.drop_reason(), Some(DropReason::AnchorMismatch));

        let out_of_range = cite("main.rs", 40, 40, "");
        let check = reader.verify_citation_without_snippet(&out_of_range, None);
        assert_eq!(check.drop_reason(), Some(DropReason::RangeInvalid));

        let long = "line\n".repeat(20);
        let (_long_dir, long_reader) = repo_with_file("long.rs", &long);
        let too_wide = cite("long.rs", 1, 20, "");
        let check = long_reader.verify_citation_without_snippet(&too_wide, None);
        assert_eq!(check.drop_reason(), Some(DropReason::SpanTooWide));
    }

    #[test]
    fn comment_only_anchor_does_not_count() {
        // The snippet matches verbatim, but the identifier lives only in a
        // comment, which rule 4 strips before the anchor check.
        let (_dir, reader) = repo_with_file("main.rs", "let y = 2; // field_x is required\n");
        let check = reader.verify_citation(
            &cite("main.rs", 1, 1, "let y = 2; // field_x is required"),
            &|text| text.contains("field_x"),
        );
        assert!(check.facts.snippet_matches);
        assert!(!check.facts.anchor_matches);
        assert_eq!(check.failure, Some(CitationFailure::AnchorMismatch));

        // Control: the same predicate over real code passes.
        let (_dir, reader) = repo_with_file("main.rs", "let field_x = 2;\n");
        let check = reader.verify_citation(&cite("main.rs", 1, 1, "let field_x = 2;"), &|text| {
            text.contains("field_x")
        });
        assert_eq!(check.facts, all_true());
    }

    #[test]
    fn hash_comment_only_anchor_does_not_count() {
        let (_dir, reader) = repo_with_file("view.py", "count = 1  # field_x default\n");
        let check = reader.verify_citation(
            &cite("view.py", 1, 1, "count = 1  # field_x default"),
            &|text| text.contains("field_x"),
        );
        assert!(!check.facts.anchor_matches);
        assert_eq!(check.failure, Some(CitationFailure::AnchorMismatch));
    }

    #[test]
    fn python_dict_key_anchors_survive_while_comment_anchor_does_not() {
        let line = "data = {\"field_a\": 1, 'field_b': 2}  # field_c";
        let (_dir, reader) = repo_with_file("view.py", &format!("{line}\n"));
        let check = reader.verify_citation(&cite("view.py", 1, 1, line), &|text| {
            text.contains("field_a") && text.contains("field_b") && !text.contains("field_c")
        });
        assert_eq!(check.facts, all_true());
        assert_eq!(check.failure, None);

        // The same predicate fails if only the comment carries the field name.
        let check = reader.verify_citation(&cite("view.py", 1, 1, line), &|text| {
            text.contains("field_c")
        });
        assert!(!check.facts.anchor_matches);
        assert_eq!(check.failure, Some(CitationFailure::AnchorMismatch));
    }

    #[test]
    fn python_line_leading_rust_attribute_comment_is_stripped() {
        let (_dir, reader) = repo_with_file("view.py", "#[secret_field]\n");
        let check = reader.verify_citation(&cite("view.py", 1, 1, "#[secret_field]"), &|text| {
            text.contains("secret_field")
        });
        assert!(check.facts.snippet_matches);
        assert!(!check.facts.anchor_matches);
        assert_eq!(check.failure, Some(CitationFailure::AnchorMismatch));
    }

    #[test]
    fn serde_rename_survives_comment_stripping() {
        let content = "#[serde(rename = \"runSummary\")]\npub struct RunSummary {\n";
        let (_dir, reader) = repo_with_file("domain.rs", content);
        let check = reader.verify_citation(&cite("domain.rs", 1, 2, content.trim_end()), &|text| {
            text.contains("runSummary")
        });
        assert_eq!(check.facts, all_true());
    }

    #[test]
    fn anchor_not_evaluated_when_earlier_rule_fails() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        // Bad range: the panicking predicate must never run.
        let check = reader.verify_citation(&cite("main.rs", 9, 9, "anything"), &|_| {
            panic!("anchor must not run when an earlier rule fails")
        });
        assert!(!check.facts.range_valid);
        assert!(!check.facts.anchor_matches);
    }

    // ------------------------------------------------------------------
    // Alignment with the pure core gate.
    // ------------------------------------------------------------------

    #[test]
    fn failure_detail_agrees_with_core_gate() {
        // For every failure variant, the detail's DropReason must equal what
        // the core gate derives from the matching facts, so the two cannot
        // drift apart. Facts are built so each rule is the first failure.
        fn facts(
            file: bool,
            range: bool,
            span: bool,
            snippet: bool,
            anchor: bool,
        ) -> CitationFacts {
            CitationFacts {
                file_exists: file,
                range_valid: range,
                span_within_cap: span,
                snippet_matches: snippet,
                anchor_matches: anchor,
            }
        }
        let file_missing = facts(false, true, true, true, true);
        let cases = [
            (
                CitationFailure::AbsolutePath {
                    cited: "/etc/passwd".to_owned(),
                },
                file_missing,
            ),
            (
                CitationFailure::ParentTraversal {
                    cited: "../x.rs".to_owned(),
                },
                file_missing,
            ),
            (
                CitationFailure::EscapingSymlink {
                    cited: "alias.rs".to_owned(),
                    resolved: PathBuf::from("/elsewhere/x.rs"),
                },
                file_missing,
            ),
            (
                CitationFailure::NotARegularFile {
                    resolved: PathBuf::from("/repo/sub"),
                },
                file_missing,
            ),
            (
                CitationFailure::FileMissing {
                    cited: "gone.rs".to_owned(),
                },
                file_missing,
            ),
            (
                CitationFailure::UnreadableFile {
                    resolved: PathBuf::from("/repo/x.rs"),
                    kind: ErrorKind::PermissionDenied,
                },
                file_missing,
            ),
            (
                CitationFailure::RangeInvalid {
                    start_line: 0,
                    end_line: 1,
                    total_lines: 4,
                },
                facts(true, false, true, true, true),
            ),
            (
                CitationFailure::SpanTooWide {
                    start_line: 1,
                    end_line: 17,
                    diff: 16,
                },
                facts(true, true, false, true, true),
            ),
            (
                CitationFailure::SnippetMismatch {
                    start_line: 1,
                    end_line: 4,
                },
                facts(true, true, true, false, true),
            ),
            (
                CitationFailure::AnchorMismatch,
                facts(true, true, true, true, false),
            ),
        ];
        for (failure, facts) in cases {
            let derived = match verify_element(SourceKind::LlmDraft, facts) {
                VerifyResult::Kept(_) => None,
                VerifyResult::Dropped(reason) => Some(reason),
            };
            assert_eq!(
                derived,
                Some(failure.drop_reason()),
                "failure = {failure:?}"
            );
            assert!(!failure.to_string().is_empty(), "failure = {failure:?}");
        }

        // A passing check has no drop reason at all.
        let check = CitationCheck {
            facts: all_true(),
            failure: None,
        };
        assert_eq!(check.drop_reason(), None);
    }

    #[test]
    fn facts_compose_with_core_verify_element() {
        let twenty_lines: String = (1..=20u32).map(|i| format!("L{i:02}\n")).collect();
        let (_dir, reader) = repo_with_file("big.rs", &twenty_lines);
        let snippet: String = (1..=17u32)
            .map(|i| format!("L{i:02}"))
            .collect::<Vec<_>>()
            .join("\n");

        let span_check = reader.verify_facts(&cite("big.rs", 1, 17, &snippet));
        assert_eq!(
            verify_element(SourceKind::LlmDraft, span_check.facts),
            VerifyResult::Dropped(DropReason::SpanTooWide)
        );

        let missing_check = reader.verify_facts(&cite("gone.rs", 1, 1, "L01"));
        assert_eq!(
            verify_element(SourceKind::LlmDraft, missing_check.facts),
            VerifyResult::Dropped(DropReason::FileMissing)
        );
    }

    #[test]
    fn error_display_and_source() {
        let (dir, _reader) = repo_with_file("main.rs", SAMPLE);
        let err = CitationReader::new(dir.path().join("main.rs"))
            .expect_err("repo root is a file, not a directory");
        assert!(err.to_string().contains("not a directory"));
        assert!(err.source().is_none());

        let err = CitationReader::new(dir.path().join("nope")).expect_err("repo root is missing");
        assert!(err.to_string().contains("missing or unreadable"));
        assert!(err.source().is_some());
    }

    // ------------------------------------------------------------------
    // Rule 5: element-aware anchor checks.
    // ------------------------------------------------------------------

    fn axum_status_symbols(code: u16) -> &'static [&'static str] {
        match code {
            200 => &["StatusCode::OK"],
            201 => &["StatusCode::CREATED"],
            204 => &["StatusCode::NO_CONTENT"],
            400 => &["StatusCode::BAD_REQUEST"],
            401 => &["StatusCode::UNAUTHORIZED"],
            404 => &["StatusCode::NOT_FOUND"],
            422 => &["StatusCode::UNPROCESSABLE_ENTITY"],
            _ => &[],
        }
    }

    fn ha_status_symbols(code: u16) -> &'static [&'static str] {
        match code {
            200 => &["HTTPStatus.OK"],
            404 => &["HTTPStatus.NOT_FOUND"],
            422 => &["HTTPStatus.UNPROCESSABLE_ENTITY"],
            _ => &[],
        }
    }

    fn teapot_status_symbols(code: u16) -> &'static [&'static str] {
        match code {
            418 => &["StatusCode::IM_A_TEAPOT"],
            _ => &[],
        }
    }

    const AXUM_IMPLICIT_OK: &[&str] = &["Json(", "IntoResponse", "(StatusCode::OK"];
    const HA_IMPLICIT_OK: &[&str] = &["self.json(", "self.json_message(", "web.Response("];

    fn axum_rules() -> AnchorRules<'static> {
        static SYMBOLS: fn(u16) -> &'static [&'static str] = axum_status_symbols;
        AnchorRules::new(SYMBOLS, AXUM_IMPLICIT_OK)
    }

    fn ha_rules() -> AnchorRules<'static> {
        static SYMBOLS: fn(u16) -> &'static [&'static str] = ha_status_symbols;
        AnchorRules::new(SYMBOLS, HA_IMPLICIT_OK)
    }

    fn request(
        task_id: &str,
        kind: ElementKind,
        pointer: &str,
        citation: Citation,
        target: AnchorTarget,
    ) -> ElementRequest {
        request_with_source(
            task_id,
            kind,
            pointer,
            SourceKind::LlmDraft,
            citation,
            target,
        )
    }

    fn request_with_source(
        task_id: &str,
        kind: ElementKind,
        pointer: &str,
        source_kind: SourceKind,
        citation: Citation,
        target: AnchorTarget,
    ) -> ElementRequest {
        ElementRequest::new(task_id, kind, pointer, source_kind, citation, target)
    }

    #[test]
    fn operation_anchor_matches_axum_const_route_paths() {
        // A constant declared in the span resolves exactly.
        let declared = "\
const MCP_PATH: &str = \"/mcp\";
fn router() -> Router {
    Router::new().route(MCP_PATH, get(handle))
}";
        assert!(operation_anchor_matches(declared, "GET", "/mcp"));
        assert!(!operation_anchor_matches(declared, "GET", "/other"));
        assert!(!operation_anchor_matches(declared, "POST", "/mcp"));

        // A constant declared elsewhere is opaque: the registration itself
        // anchors, like a Go constant operand.
        let opaque = "Router::new().route(MCP_PATH, get(handle))";
        assert!(operation_anchor_matches(opaque, "GET", "/mcp"));
        assert!(operation_anchor_matches(opaque, "GET", "/anything"));
        assert!(!operation_anchor_matches(opaque, "POST", "/anything"));

        // Qualified constants and parenthesized literals are registrations.
        assert!(operation_anchor_matches(
            "Router::new().route(crate::api::ROUTE, get(handle))",
            "GET",
            "/api/route"
        ));
        assert!(operation_anchor_matches(
            "Router::new().route((\"/api/route\"), get(handle))",
            "GET",
            "/api/route"
        ));
        // `concat!` literal chunks must be consistent.
        assert!(operation_anchor_matches(
            "Router::new().route(concat!(\"/api\", \"/runs\"), get(handle))",
            "GET",
            "/api/runs"
        ));
        assert!(!operation_anchor_matches(
            "Router::new().route(concat!(\"/api\", \"/runs\"), get(handle))",
            "GET",
            "/api/other"
        ));
        // Call operands are not constants: fail closed.
        assert!(!operation_anchor_matches(
            "Router::new().route(build_path(), get(handle))",
            "GET",
            "/api/runs"
        ));
        // Trivia between `concat!` and the comma must not turn the closing
        // quote into a string opener (which would mask the rest).
        for trailing in ["", " ", " /* post */", " // post\n"] {
            let declaration =
                format!("Router::new().route(concat!(\"/api\", \"/runs\"){trailing}, get(handle))");
            assert!(
                operation_anchor_matches(&declaration, "GET", "/api/runs"),
                "concat! with {trailing:?} before the comma"
            );
        }
        // Rust comments are trivia for the method matcher: an odd quote or a
        // comment marker inside one must not mask the method expression.
        for comment in ["/* \" */", "/* // */", "/* #note */", "/* r#\"fake\"# */"] {
            let declaration = format!("Router::new().route(PATH, {comment} get(handle))");
            assert!(
                operation_anchor_matches(&declaration, "GET", "/x"),
                "method after {comment:?}"
            );
            let declaration = format!("Router::new().route({comment} PATH, get(handle))");
            assert!(
                operation_anchor_matches(&declaration, "GET", "/x"),
                "path after {comment:?}"
            );
        }
    }

    #[test]
    fn operation_anchor_matches_axum_route_and_chained_methods() {
        let server = "\
let app = Router::new()
    .route(\"/api/runs\", get(get_runs).post(post_run))
    .route(
        \"/api/operators\",
        get(list_operators).delete(delete_operator),
    );
";
        let (_dir, reader) = repo_with_file("server.rs", server);
        let rules = AnchorRules::empty();

        let line2 = cite(
            "server.rs",
            2,
            2,
            "    .route(\"/api/runs\", get(get_runs).post(post_run))",
        );
        for method in ["GET", "get", "POST", "post"] {
            let result = reader.verify_element_citation(
                &request(
                    "route:/api/runs",
                    ElementKind::Operation,
                    "/paths/~1api~1runs/get",
                    line2.clone(),
                    AnchorTarget::operation(method, "/api/runs"),
                ),
                &rules,
            );
            assert!(
                result.is_kept(),
                "method {method} should anchor: {result:?}"
            );
        }
        for (method, path) in [
            ("DELETE", "/api/runs"),
            ("GET", "/api/operators"),
            ("GET", "/api/runs/{id}"),
            ("GET", "/api"),
        ] {
            let result = reader.verify_element_citation(
                &request(
                    "route:/api/runs",
                    ElementKind::Operation,
                    "/paths",
                    line2.clone(),
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            );
            let dropped = result.drop_record().expect("should drop");
            assert_eq!(dropped.drop_reason, DropReason::AnchorMismatch);
            assert_eq!(dropped.element_kind, ElementKind::Operation);
        }

        // Multiline `.route(` registration with chained get().delete().
        let multiline_snippet = "    .route(\n        \"/api/operators\",\n        get(list_operators).delete(delete_operator),\n    );";
        let multiline = cite("server.rs", 3, 6, multiline_snippet);
        for method in ["GET", "DELETE"] {
            let result = reader.verify_element_citation(
                &request(
                    "route:/api/operators",
                    ElementKind::Operation,
                    "/paths/~1api~1operators",
                    multiline.clone(),
                    AnchorTarget::operation(method, "/api/operators"),
                ),
                &rules,
            );
            assert!(result.is_kept(), "method {method}: {result:?}");
        }
        let result = reader.verify_element_citation(
            &request(
                "route:/api/operators",
                ElementKind::Operation,
                "/paths/~1api~1operators",
                multiline,
                AnchorTarget::operation("POST", "/api/operators"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // Path parameter routes are not anchored by their prefix, and a path
        // containing `get` cannot satisfy method GET by itself.
        let other = "let app = Router::new()\n    .route(\"/api/runs/{id}\", get(get_run))\n    .route(\"/api/get\", post(post_get));\n";
        let (_dir, reader) = repo_with_file("routes.rs", other);
        let result = reader.verify_element_citation(
            &request(
                "route:/api/runs",
                ElementKind::Operation,
                "/paths",
                cite(
                    "routes.rs",
                    2,
                    2,
                    "    .route(\"/api/runs/{id}\", get(get_run))",
                ),
                AnchorTarget::operation("GET", "/api/runs"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
        let result = reader.verify_element_citation(
            &request(
                "route:/api/get",
                ElementKind::Operation,
                "/paths",
                cite(
                    "routes.rs",
                    3,
                    3,
                    "    .route(\"/api/get\", post(post_get));",
                ),
                AnchorTarget::operation("GET", "/api/get"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn operation_anchor_matches_template_accepts_framework_path_spellings() {
        // Axum-style template in source, normalized template in the spec.
        let rust = "    .route(\"/users/:id\", get(get_user))";
        assert!(operation_anchor_matches_template(
            rust,
            "GET",
            "/users/{id}",
            AnchorLanguage::Rust
        ));
        assert!(!operation_anchor_matches_template(
            rust,
            "POST",
            "/users/{id}",
            AnchorLanguage::Rust
        ));
        assert!(!operation_anchor_matches_template(
            rust,
            "GET",
            "/users/{other}",
            AnchorLanguage::Rust
        ));
        // Exact templates still match without the normalization fallback.
        assert!(operation_anchor_matches_template(
            "    .route(\"/users/{id}\", get(get_user))",
            "GET",
            "/users/{id}",
            AnchorLanguage::Rust
        ));
        // Express spelling under JavaScript scanning.
        let js = "app.get('/users/:id', getUser);";
        assert!(operation_anchor_matches_template(
            js,
            "GET",
            "/users/{id}",
            AnchorLanguage::JavaScript
        ));
        // A mounted router declares only its suffix.
        let mounted = "router.get(\"/:id\", (req, res) => res.json({}));";
        assert!(operation_anchor_matches_template(
            mounted,
            "GET",
            "/products/{id}",
            AnchorLanguage::JavaScript
        ));
        assert!(!operation_anchor_matches_template(
            mounted,
            "POST",
            "/products/{id}",
            AnchorLanguage::JavaScript
        ));
        assert!(!operation_anchor_matches_template(
            "router.get(\"/other\", handler);",
            "GET",
            "/products/{id}",
            AnchorLanguage::JavaScript
        ));
    }

    #[test]
    fn operation_anchor_matches_axum_fallback_declarations() {
        let server = "\
let app = Router::new()
    .route(\"/api/runs\", get(get_runs))
    .fallback(static_fallback)
    .fallback_service(serve_dir());
";
        let (_dir, reader) = repo_with_file("server.rs", server);
        let rules = AnchorRules::empty();

        for (line, snippet) in [
            (3, "    .fallback(static_fallback)"),
            (4, "    .fallback_service(serve_dir());"),
        ] {
            let citation = cite("server.rs", line, line, snippet);
            for method in ["GET", "get"] {
                let result = reader.verify_element_citation(
                    &request(
                        "route:GET /*",
                        ElementKind::Operation,
                        "/paths",
                        citation.clone(),
                        AnchorTarget::operation(method, "/*"),
                    ),
                    &rules,
                );
                assert!(
                    result.is_kept(),
                    "fallback line {line} method {method}: {result:?}"
                );
            }
            for (method, path) in [("POST", "/*"), ("GET", "/"), ("GET", "/api/runs")] {
                let result = reader.verify_element_citation(
                    &request(
                        "route:GET /*",
                        ElementKind::Operation,
                        "/paths",
                        citation.clone(),
                        AnchorTarget::operation(method, path),
                    ),
                    &rules,
                );
                assert_eq!(
                    result.drop_record().map(|d| d.drop_reason),
                    Some(DropReason::AnchorMismatch),
                    "method {method} path {path} must not anchor on fallback"
                );
            }
        }

        // String literals and unbalanced declarations fail closed.
        assert!(!operation_anchor_matches(
            "let s = \".fallback(static_fallback)\";",
            "GET",
            "/*"
        ));
        assert!(!operation_anchor_matches(
            "app.fallback(static_fallback",
            "GET",
            "/*"
        ));
        assert!(!operation_anchor_matches(
            &strip_comments("// .fallback(static_fallback)\nlet x = 1;", true),
            "GET",
            "/*"
        ));
        assert!(!operation_anchor_matches(
            "let x = 1; /* .fallback(static_fallback) */",
            "GET",
            "/*"
        ));
    }

    #[test]
    fn identifier_anchor_boundaries_and_serde_renames() {
        let rust = "\
pub struct RunSummary {
    #[serde(rename = \"runSummary\")] // run_summary
    pub run_summary: String,
    pub id: String,
}
";
        let (_dir, reader) = repo_with_file("domain.rs", rust);
        let rules = AnchorRules::empty();

        let rename_line = cite(
            "domain.rs",
            2,
            2,
            "    #[serde(rename = \"runSummary\")] // run_summary",
        );
        // The preserved serde rename anchors the serialized name.
        let result = reader.verify_element_citation(
            &request(
                "schema:RunSummary",
                ElementKind::RequestField,
                "/properties/runSummary",
                rename_line.clone(),
                AnchorTarget::identifier("runSummary"),
            ),
            &rules,
        );
        assert!(result.is_kept(), "{result:?}");
        // The trailing comment mentioning the Rust field name was stripped.
        let result = reader.verify_element_citation(
            &request(
                "schema:RunSummary",
                ElementKind::RequestField,
                "/properties/run_summary",
                rename_line,
                AnchorTarget::identifier("run_summary"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        let field_line = cite("domain.rs", 3, 3, "    pub run_summary: String,");
        let result = reader.verify_element_citation(
            &request(
                "schema:RunSummary",
                ElementKind::RequestField,
                "/properties/run_summary",
                field_line.clone(),
                AnchorTarget::identifier("run_summary"),
            ),
            &rules,
        );
        assert!(result.is_kept());
        for partial in ["run", "summary", "run_summar", "run_summary_extra"] {
            let result = reader.verify_element_citation(
                &request(
                    "schema:RunSummary",
                    ElementKind::RequestField,
                    "/properties",
                    field_line.clone(),
                    AnchorTarget::identifier(partial),
                ),
                &rules,
            );
            assert_eq!(
                result.drop_record().map(|d| d.drop_reason),
                Some(DropReason::AnchorMismatch),
                "partial identifier {partial} must not match"
            );
        }

        let id_line = cite("domain.rs", 4, 4, "    pub id: String,");
        for kind in [
            ElementKind::Param,
            ElementKind::RequestField,
            ElementKind::ResponseField,
            ElementKind::Header,
        ] {
            let result = reader.verify_element_citation(
                &request(
                    "task",
                    kind,
                    "/properties/id",
                    id_line.clone(),
                    AnchorTarget::identifier("id"),
                ),
                &rules,
            );
            assert!(result.is_kept(), "kind {kind:?}: {result:?}");
        }
    }

    #[test]
    fn identifier_anchor_accepts_serde_tag_and_content_names() {
        // A serde tag/content key is a serialization position exactly like
        // `rename`: the wire name only appears inside a string literal.
        let attribute = "#[serde(tag = \"kind\", content = \"data\")]";
        assert!(identifier_anchor_matches(attribute, "kind"));
        assert!(identifier_anchor_matches(attribute, "data"));
        // Unrelated names in ordinary string positions still never anchor.
        assert!(!identifier_anchor_matches(attribute, "other"));
        // Only the wire-name keys qualify: `alias` is not a serialization
        // position even inside a serde attribute.
        assert!(!identifier_anchor_matches(
            "#[serde(alias = \"kind\")]",
            "kind"
        ));
    }

    #[test]
    fn identifier_anchor_accepts_go_json_tags_and_python_field_aliases() {
        // Go struct tag: the wire name is a string value inside a raw-string
        // tag, not a quoted key.
        let go = "type Beat struct {\n\tCharacterIDs []string `json:\"character_ids\"`\n\tName string `json:\"name,omitempty\"`\n\tOther string `json:\"other\"`\n}\n";
        assert!(identifier_anchor_matches_in(
            go,
            "character_ids",
            AnchorLanguage::Go
        ));
        assert!(identifier_anchor_matches_in(go, "name", AnchorLanguage::Go));
        assert!(!identifier_anchor_matches_in(
            go,
            "character",
            AnchorLanguage::Go
        ));
        assert!(!identifier_anchor_matches_in(
            go,
            "other_name",
            AnchorLanguage::Go
        ));
        // A plain string mentioning the name is not a tag position.
        assert!(!identifier_anchor_matches_in(
            "var s = \"json:\\\"character_ids\\\"\"",
            "character_ids",
            AnchorLanguage::Go
        ));

        // Pydantic Field(alias=...) and Annotated[..., Field(alias=...)].
        let py = "class Order(BaseModel):\n    name: str = Field(alias=\"fullName\")\n    nickname: Annotated[str, Field(alias='nickName')]\n    plain: str = Field(alias = \"spaced\")\n";
        assert!(identifier_anchor_matches_in(
            py,
            "fullName",
            AnchorLanguage::Python
        ));
        assert!(identifier_anchor_matches_in(
            py,
            "nickName",
            AnchorLanguage::Python
        ));
        assert!(identifier_anchor_matches_in(
            py,
            "spaced",
            AnchorLanguage::Python
        ));
        assert!(!identifier_anchor_matches_in(
            py,
            "full",
            AnchorLanguage::Python
        ));
        // alias= outside a Pydantic field call does not anchor.
        assert!(!identifier_anchor_matches_in(
            "foo(alias=\"fullName\")",
            "fullName",
            AnchorLanguage::Python
        ));
        // The alias rule is Python-only.
        assert!(!identifier_anchor_matches_in(
            py,
            "fullName",
            AnchorLanguage::Go
        ));
        // Negative cases: alias= on a longer identifier, nested call values,
        // f-strings, triple-quoted strings, and alias= inside another string.
        assert!(!identifier_anchor_matches_in(
            "Field(my_alias=\"x\")",
            "x",
            AnchorLanguage::Python
        ));
        assert!(!identifier_anchor_matches_in(
            "Field(alias=make(\"x\"))",
            "x",
            AnchorLanguage::Python
        ));
        assert!(!identifier_anchor_matches_in(
            "Field(alias=f\"x\")",
            "x",
            AnchorLanguage::Python
        ));
        assert!(!identifier_anchor_matches_in(
            "s = \"Field(alias=\\\"x\\\")\"",
            "x",
            AnchorLanguage::Python
        ));
        // A preceding argument string with an unbalanced delimiter must not
        // hide the enclosing Field call.
        assert!(identifier_anchor_matches_in(
            "Field(description=\"a ( b\", alias=\"parenBeforeWire\")",
            "parenBeforeWire",
            AnchorLanguage::Python
        ));
        // The adapter's other static alias literal forms anchor too:
        // implicit adjacent-literal concatenation, triple-quoted, and raw.
        assert!(identifier_anchor_matches_in(
            "Field(alias=\"concat\" \"Name\")",
            "concatName",
            AnchorLanguage::Python
        ));
        assert!(identifier_anchor_matches_in(
            "Field(alias=\"\"\"tripleName\"\"\")",
            "tripleName",
            AnchorLanguage::Python
        ));
        assert!(identifier_anchor_matches_in(
            "Field(alias=r\"rawName\")",
            "rawName",
            AnchorLanguage::Python
        ));
        // A raw string that is not in struct-tag position (assignment or
        // statement operand) never anchors a Go property name.
        assert!(!identifier_anchor_matches_in(
            "var s = `json:\"character_ids\"`",
            "character_ids",
            AnchorLanguage::Go
        ));
        assert!(!identifier_anchor_matches_in(
            "return `json:\"character_ids\"`",
            "character_ids",
            AnchorLanguage::Go
        ));
        assert!(!identifier_anchor_matches_in(
            "f(`json:\"character_ids\"`)",
            "character_ids",
            AnchorLanguage::Go
        ));
        // A Unicode identifier prefix is not the `alias` keyword.
        assert!(!identifier_anchor_matches_in(
            "Field(éalias=\"x\")",
            "x",
            AnchorLanguage::Python
        ));
    }

    #[test]
    fn identifier_anchor_accepts_python_dict_keys_and_rejects_comments() {
        let python = "\
data = {\"field_a\": 1, 'field_b': 2, \"field_ab\": 3}
# {\"field_c\": 1}
";
        let (_dir, reader) = repo_with_file("view.py", python);
        let rules = AnchorRules::empty();
        let line1 = cite(
            "view.py",
            1,
            1,
            "data = {\"field_a\": 1, 'field_b': 2, \"field_ab\": 3}",
        );

        for name in ["field_a", "field_b", "field_ab"] {
            let result = reader.verify_element_citation(
                &request(
                    "schema:data",
                    ElementKind::ResponseField,
                    &format!("/properties/{name}"),
                    line1.clone(),
                    AnchorTarget::identifier(name),
                ),
                &rules,
            );
            assert!(result.is_kept(), "name {name}: {result:?}");
        }
        for name in ["field", "field_c", "field_"] {
            let result = reader.verify_element_citation(
                &request(
                    "schema:data",
                    ElementKind::ResponseField,
                    "/properties",
                    line1.clone(),
                    AnchorTarget::identifier(name),
                ),
                &rules,
            );
            assert_eq!(
                result.drop_record().map(|d| d.drop_reason),
                Some(DropReason::AnchorMismatch),
                "name {name} must not match"
            );
        }

        // A dict key that exists only inside a Python comment never anchors.
        let result = reader.verify_element_citation(
            &request(
                "schema:data",
                ElementKind::ResponseField,
                "/properties/field_c",
                cite("view.py", 2, 2, "# {\"field_c\": 1}"),
                AnchorTarget::identifier("field_c"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn identifier_anchor_handles_header_names() {
        let rules = AnchorRules::empty();

        // Header name in key position (e.g. a JSON response header map).
        let keyed = "let headers = json!({\"X-Request-ID\": run_id});\n";
        let (_dir, reader) = repo_with_file("server.rs", keyed);
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Header,
                "/headers/X-Request-ID",
                cite("server.rs", 1, 1, keyed.trim_end()),
                AnchorTarget::identifier("X-Request-ID"),
            ),
            &rules,
        );
        assert!(result.is_kept(), "{result:?}");

        // A plain argument-position string literal never anchors (fail
        // closed): identifiers inside ordinary strings are not evidence.
        let plain = "headers.insert(\"X-Request-ID\", value);\n";
        let (_dir, reader) = repo_with_file("server.rs", plain);
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Header,
                "/headers/X-Request-ID",
                cite("server.rs", 1, 1, plain.trim_end()),
                AnchorTarget::identifier("X-Request-ID"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn status_code_literals_symbols_and_implicit_ok_markers() {
        let rust = "\
async fn post_run() -> impl IntoResponse {
    (StatusCode::CREATED, Json(summary))
}
async fn not_found() -> StatusCode {
    StatusCode::NOT_FOUND
}
async fn explicit_ok() -> (u16, &'static str) {
    (200, \"ok\")
}
async fn implicit_ok() -> Json<RunSummary> {
    Json(summary)
}
async fn numeric_404() -> (u16, &'static str) {
    (404, \"missing\")
}
async fn not_200_substring() -> (u16, &'static str) {
    (1200, \"nope\")
}
async fn status_ok() -> StatusCode {
    StatusCode::OK
}
";
        let (_dir, reader) = repo_with_file("server.rs", rust);
        let rules = axum_rules();
        let empty = AnchorRules::empty();

        let verify_status = |line: u32, snippet: &str, code: u16, rules: &AnchorRules<'_>| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::StatusCode,
                    &format!("/responses/{code}"),
                    cite("server.rs", line, line, snippet),
                    AnchorTarget::status_code(code),
                ),
                rules,
            )
        };

        // 201 anchors on the adapter-declared symbol.
        let created = "    (StatusCode::CREATED, Json(summary))";
        assert!(verify_status(2, created, 201, &rules).is_kept());
        // Non-200 never matches implicit-OK markers, even when `Json(` is present.
        let created_without_symbols = verify_status(2, created, 201, &empty);
        assert_eq!(
            created_without_symbols.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // 200 accepts explicit literal, status symbol, or implicit-OK marker.
        let explicit_ok = "    (200, \"ok\")";
        assert!(verify_status(8, explicit_ok, 200, &empty).is_kept());
        let status_ok = "    StatusCode::OK";
        assert!(verify_status(20, status_ok, 200, &rules).is_kept());
        assert!(!verify_status(20, status_ok, 200, &empty).is_kept());
        let implicit_ok = "    Json(summary)";
        assert!(verify_status(11, implicit_ok, 200, &rules).is_kept());
        assert!(!verify_status(11, implicit_ok, 200, &empty).is_kept());
        // Non-200 must not match implicit OK markers.
        assert!(!verify_status(11, implicit_ok, 201, &rules).is_kept());

        // 404 accepts explicit literal or adapter symbol.
        let symbol_404 = "    StatusCode::NOT_FOUND";
        assert!(verify_status(5, symbol_404, 404, &rules).is_kept());
        assert!(!verify_status(5, symbol_404, 404, &empty).is_kept());
        let literal_404 = "    (404, \"missing\")";
        assert!(verify_status(14, literal_404, 404, &empty).is_kept());
        assert!(!verify_status(14, literal_404, 201, &empty).is_kept());

        // Numeric literal matching uses identifier boundaries (`1200` != `200`).
        let wide_number = "    (1200, \"nope\")";
        assert!(!verify_status(17, wide_number, 200, &empty).is_kept());

        // Symbols and implicit-OK markers are supplied by the adapter/rules.
        let python = "\
return self.json({\"status\": \"ok\"})
raise HTTPStatus.UNPROCESSABLE_ENTITY
";
        let (_dir, reader) = repo_with_file("view.py", python);
        let ha = ha_rules();
        let line1 = "return self.json({\"status\": \"ok\"})";
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::StatusCode,
                "/responses/200",
                cite("view.py", 1, 1, line1),
                AnchorTarget::status_code(200),
            ),
            &ha,
        );
        assert!(result.is_kept(), "{result:?}");
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::StatusCode,
                "/responses/201",
                cite("view.py", 1, 1, line1),
                AnchorTarget::status_code(201),
            ),
            &ha,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::StatusCode,
                "/responses/422",
                cite("view.py", 2, 2, "raise HTTPStatus.UNPROCESSABLE_ENTITY"),
                AnchorTarget::status_code(422),
            ),
            &ha,
        );
        assert!(result.is_kept(), "{result:?}");

        // Custom adapter rules for a non-built-in code.
        let custom_rules = {
            static SYMBOLS: fn(u16) -> &'static [&'static str] = teapot_status_symbols;
            AnchorRules::new(SYMBOLS, &["teapot("])
        };
        let teapot = "    return teapot(StatusCode::IM_A_TEAPOT);";
        let (_dir, reader) = repo_with_file("tea.rs", &format!("{teapot}\n"));
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::StatusCode,
                "/responses/418",
                cite("tea.rs", 1, 1, teapot),
                AnchorTarget::status_code(418),
            ),
            &custom_rules,
        );
        assert!(result.is_kept(), "{result:?}");
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::StatusCode,
                "/responses/418",
                cite("tea.rs", 1, 1, teapot),
                AnchorTarget::status_code(418),
            ),
            &empty,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn security_anchor_matches_guards_middleware_and_requires_auth() {
        let rust = "\
if let Err(resp) = require_write_gate(&state, &headers, addr) {
    return resp;
}
let app = Router::new().layer(middleware::from_fn(auth));
let unrelated = compute();
let commented = 1; // requires_auth
";
        let (_dir, reader) = repo_with_file("server.rs", rust);
        let rules = AnchorRules::empty();
        let verify = |line: u32, snippet: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Security,
                    "/security",
                    cite("server.rs", line, line, snippet),
                    AnchorTarget::security(),
                ),
                &rules,
            )
        };
        assert!(
            verify(
                1,
                "if let Err(resp) = require_write_gate(&state, &headers, addr) {"
            )
            .is_kept()
        );
        assert!(
            verify(
                4,
                "let app = Router::new().layer(middleware::from_fn(auth));"
            )
            .is_kept()
        );
        assert!(!verify(5, "let unrelated = compute();").is_kept());
        // Token only in a comment is stripped before the anchor check.
        assert!(!verify(6, "let commented = 1; // requires_auth").is_kept());

        let python = "\
class MyView(HomeAssistantView):
    requires_auth = False
    @requires_auth
";
        let (_dir, reader) = repo_with_file("view.py", python);
        for (line, snippet) in [(2, "    requires_auth = False"), (3, "    @requires_auth")] {
            let result = reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Security,
                    "/security",
                    cite("view.py", line, line, snippet),
                    AnchorTarget::security(),
                ),
                &rules,
            );
            assert!(result.is_kept(), "line {line}: {result:?}");
        }
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Security,
                "/security",
                cite("view.py", 1, 1, "class MyView(HomeAssistantView):"),
                AnchorTarget::security(),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn security_anchor_matches_go_guards_and_rejects_plain_mentions() {
        let go = "\
func routes(r chi.Router) {
    r.Use(RequireAuth)
    log.Println(\"RequireAuth\")
    // RequireAuth is configured elsewhere
}
";
        let (_dir, reader) = repo_with_file("handler.go", go);
        let rules = AnchorRules::empty();
        let verify = |line: u32, snippet: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Security,
                    "/security",
                    cite("handler.go", line, line, snippet),
                    AnchorTarget::security(),
                ),
                &rules,
            )
        };
        assert!(verify(2, "    r.Use(RequireAuth)").is_kept());
        for (line, snippet) in [
            (3, "    log.Println(\"RequireAuth\")"),
            (4, "    // RequireAuth is configured elsewhere"),
        ] {
            let result = verify(line, snippet);
            assert_eq!(
                result.drop_record().map(|d| d.drop_reason),
                Some(DropReason::AnchorMismatch),
                "line {line}: {result:?}"
            );
        }
    }

    #[test]
    fn description_is_gated_on_verified_parent() {
        assert!(!description_allowed(false));
        assert!(description_allowed(true));
        assert_eq!(description_evidence(false), None);
        assert_eq!(description_evidence(true), Some(Evidence::Inferred));

        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let rules = AnchorRules::empty();
        let citation = cite("main.rs", 1, 1, "fn handler() {");

        // Cited description: denied parent -> AnchorMismatch; allowed -> Cited.
        let denied = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Description,
                "/description",
                citation.clone(),
                AnchorTarget::description(false),
            ),
            &rules,
        );
        let dropped = denied
            .drop_record()
            .expect("description without parent must drop");
        assert_eq!(dropped.drop_reason, DropReason::AnchorMismatch);
        assert_eq!(dropped.element_kind, ElementKind::Description);
        assert_eq!(dropped.citation, Some(citation.clone()));

        let allowed = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Description,
                "/description",
                citation,
                AnchorTarget::description(true),
            ),
            &rules,
        );
        match allowed {
            ElementResult::Kept(kept) => {
                assert_eq!(kept.element_kind, ElementKind::Description);
                assert_eq!(kept.evidence, Evidence::Cited);
            }
            other => panic!("description under verified parent should pass: {other:?}"),
        }

        // Uncited description via the dedicated entry point: verified parent
        // keeps Inferred evidence, denied parent drops with AnchorMismatch.
        let uncited_allowed = reader.verify_description("route", "/description", true);
        match uncited_allowed {
            ElementResult::Kept(kept) => {
                assert_eq!(kept.element_kind, ElementKind::Description);
                assert_eq!(kept.evidence, Evidence::Inferred);
                assert_eq!(kept.citation, None);
                assert!(kept.check.passed());
            }
            other => panic!("uncited description under verified parent: {other:?}"),
        }
        let uncited_denied = reader.verify_description("route", "/description", false);
        let dropped = uncited_denied
            .drop_record()
            .expect("uncited description without parent must drop");
        assert_eq!(dropped.drop_reason, DropReason::AnchorMismatch);
        assert_eq!(dropped.citation, None);
        assert_eq!(dropped.check.failure, Some(CitationFailure::AnchorMismatch));

        // Same via the generic API with an explicit source kind.
        let via_request = reader.verify_element_citation(
            &ElementRequest::new_uncited(
                "route",
                ElementKind::Description,
                "/description",
                SourceKind::LlmDraft,
                AnchorTarget::description(true),
            ),
            &rules,
        );
        match via_request {
            ElementResult::Kept(kept) => {
                assert_eq!(kept.evidence, Evidence::Inferred);
                assert_eq!(kept.citation, None);
            }
            other => panic!("uncited description request should pass: {other:?}"),
        }

        // Any other uncited element kind fails closed.
        let uncited_field = reader.verify_element_citation(
            &ElementRequest::new_uncited(
                "route",
                ElementKind::RequestField,
                "/properties/id",
                SourceKind::LlmDraft,
                AnchorTarget::identifier("id"),
            ),
            &rules,
        );
        assert_eq!(
            uncited_field.drop_record().map(|d| d.drop_reason),
            Some(DropReason::FileMissing)
        );
    }

    #[test]
    fn deterministic_static_description_gate_is_enforced_for_every_source_kind() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let rules = AnchorRules::empty();
        let citation = cite("main.rs", 1, 1, "fn handler() {");

        // Cited DeterministicStatic description without a verified parent is
        // dropped: the Description gate overrides the static exemption.
        let denied = reader.verify_element_citation(
            &request_with_source(
                "route",
                ElementKind::Description,
                "/description",
                SourceKind::DeterministicStatic,
                citation.clone(),
                AnchorTarget::description(false),
            ),
            &rules,
        );
        let dropped = denied
            .drop_record()
            .expect("static description without parent must drop");
        assert_eq!(dropped.drop_reason, DropReason::AnchorMismatch);

        // Uncited DeterministicStatic description is also gated.
        let denied_uncited = reader.verify_element_citation(
            &ElementRequest::new_uncited(
                "route",
                ElementKind::Description,
                "/description",
                SourceKind::DeterministicStatic,
                AnchorTarget::description(false),
            ),
            &rules,
        );
        assert_eq!(
            denied_uncited.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // Verified parent keeps the uncited description as Inferred.
        let allowed_uncited = reader.verify_element_citation(
            &ElementRequest::new_uncited(
                "route",
                ElementKind::Description,
                "/description",
                SourceKind::DeterministicStatic,
                AnchorTarget::description(true),
            ),
            &rules,
        );
        match allowed_uncited {
            ElementResult::Kept(kept) => assert_eq!(kept.evidence, Evidence::Inferred),
            other => panic!("verified-parent static description should pass: {other:?}"),
        }

        // Structural DeterministicStatic elements keep the documented core
        // exemption: an anchor mismatch still yields Kept(Static).
        let (_model_dir, model_reader) =
            repo_with_file("model.rs", "pub struct Run {\n    pub id: String,\n}\n");
        let kept_static = model_reader.verify_element_citation(
            &request_with_source(
                "schema:Run",
                ElementKind::RequestField,
                "/properties/missing",
                SourceKind::DeterministicStatic,
                cite("model.rs", 2, 2, "    pub id: String,"),
                AnchorTarget::identifier("missing"),
            ),
            &rules,
        );
        match kept_static {
            ElementResult::Kept(kept) => {
                assert_eq!(kept.evidence, Evidence::Static);
                assert!(!kept.check.facts.anchor_matches);
            }
            other => panic!("structural static element should stay kept: {other:?}"),
        }
    }

    #[test]
    fn comment_only_anchors_fail_for_every_element_kind() {
        let rust = "\
// .route(\"/api/x\", get(handler))
// 404
// requires_auth
// field_x
let y = 2;
";
        let (_dir, reader) = repo_with_file("server.rs", rust);
        let rules = axum_rules();
        let cases = [
            (
                ElementKind::Operation,
                AnchorTarget::operation("GET", "/api/x"),
                cite("server.rs", 1, 1, "// .route(\"/api/x\", get(handler))"),
            ),
            (
                ElementKind::StatusCode,
                AnchorTarget::status_code(404),
                cite("server.rs", 2, 2, "// 404"),
            ),
            (
                ElementKind::Security,
                AnchorTarget::security(),
                cite("server.rs", 3, 3, "// requires_auth"),
            ),
            (
                ElementKind::RequestField,
                AnchorTarget::identifier("field_x"),
                cite("server.rs", 4, 4, "// field_x"),
            ),
        ];
        for (kind, target, citation) in cases {
            let result = reader.verify_element_citation(
                &request("task", kind, "/pointer", citation.clone(), target),
                &rules,
            );
            let dropped = result.drop_record().expect("comment-only anchor must drop");
            assert_eq!(dropped.drop_reason, DropReason::AnchorMismatch, "{kind:?}");
            assert_eq!(dropped.element_kind, kind);
            assert_eq!(dropped.citation, Some(citation));
        }
    }

    #[test]
    fn element_drop_records_and_batch_conservation() {
        let (_dir, reader) = repo_with_file(
            "server.rs",
            "let app = Router::new()\n    .route(\"/api/runs\", get(get_runs).post(post_run))\n",
        );
        fs::write(
            _dir.path().join("model.rs"),
            "pub struct Run {\n    pub id: String,\n}\n",
        )
        .expect("write model.rs");
        let rules = axum_rules();

        let route = cite(
            "server.rs",
            2,
            2,
            "    .route(\"/api/runs\", get(get_runs).post(post_run))",
        );
        let field = cite("model.rs", 2, 2, "    pub id: String,");
        let mut wide_snippet = String::new();
        for i in 1..=17 {
            if i > 1 {
                wide_snippet.push('\n');
            }
            wide_snippet.push_str(&format!("line {i}"));
        }
        let mut wide_file = String::new();
        for i in 1..=17 {
            wide_file.push_str(&format!("line {i}\n"));
        }
        fs::write(_dir.path().join("wide.rs"), wide_file).expect("write wide.rs");

        let batch = vec![
            request(
                "route:GET /api/runs",
                ElementKind::Operation,
                "/paths/~1api~1runs/get",
                route.clone(),
                AnchorTarget::operation("GET", "/api/runs"),
            ),
            request(
                "route:GET /api/runs",
                ElementKind::ResponseField,
                "/components/schemas/Run/properties/missing",
                field.clone(),
                AnchorTarget::identifier("missing"),
            ),
            request(
                "route:GET /api/runs",
                ElementKind::RequestField,
                "/properties/id",
                cite("../secret.rs", 1, 1, "secret"),
                AnchorTarget::identifier("id"),
            ),
            request(
                "route:GET /api/runs",
                ElementKind::StatusCode,
                "/responses/404",
                route.clone(),
                AnchorTarget::status_code(404),
            ),
            request(
                "route:GET /api/runs",
                ElementKind::ResponseField,
                "/properties/id",
                cite("model.rs", 2, 2, "    pub nope: String,"),
                AnchorTarget::identifier("id"),
            ),
            request(
                "route:GET /api/runs",
                ElementKind::ResponseField,
                "/properties/id",
                cite("model.rs", 99, 99, "anything"),
                AnchorTarget::identifier("id"),
            ),
            request(
                "route:GET /api/runs",
                ElementKind::ResponseField,
                "/properties/wide",
                cite("wide.rs", 1, 17, &wide_snippet),
                AnchorTarget::identifier("line 1"),
            ),
        ];

        let result = reader.verify_element_batch(&batch, &rules);
        assert_eq!(result.kept.len(), 1);
        assert_eq!(result.dropped.len(), 6);
        assert_eq!(result.kept.len() + result.dropped.len(), batch.len());
        assert_eq!(result.kept[0].task_id, "route:GET /api/runs");
        assert_eq!(result.kept[0].evidence, Evidence::Cited);

        let expected = [
            (1, DropReason::AnchorMismatch),
            (2, DropReason::FileMissing),
            (3, DropReason::AnchorMismatch),
            (4, DropReason::SnippetMismatch),
            (5, DropReason::RangeInvalid),
            (6, DropReason::SpanTooWide),
        ];
        for (dropped, (index, reason)) in result.dropped.iter().zip(expected) {
            let input = &batch[index];
            assert_eq!(dropped.task_id, input.task_id);
            assert_eq!(dropped.element_kind, input.kind);
            assert_eq!(dropped.pointer, input.pointer);
            assert_eq!(dropped.citation, input.citation);
            assert_eq!(dropped.drop_reason, reason, "batch index {index}");
            assert_eq!(
                dropped
                    .check
                    .failure
                    .as_ref()
                    .map(CitationFailure::drop_reason),
                Some(reason),
                "failure detail agrees with core drop reason at index {index}"
            );
            assert_eq!(dropped.check.drop_reason(), Some(reason));
        }
    }

    #[test]
    fn path_traversal_and_confinement_still_enforced_through_element_api() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let rules = AnchorRules::empty();
        for (cited, expected_failure) in [
            ("../secret.rs", "escapes the repo root via '..'"),
            ("/etc/passwd", "absolute"),
        ] {
            let result = reader.verify_element_citation(
                &request(
                    "task",
                    ElementKind::RequestField,
                    "/properties/id",
                    cite(cited, 1, 1, "anything"),
                    AnchorTarget::identifier("id"),
                ),
                &rules,
            );
            let dropped = result.drop_record().expect("traversal must be dropped");
            assert_eq!(dropped.drop_reason, DropReason::FileMissing);
            let failure = dropped.check.failure.as_ref().expect("failure detail");
            assert!(
                failure.to_string().contains(expected_failure),
                "cited {cited}: {failure}"
            );
        }
    }

    #[test]
    fn operation_anchor_requires_path_and_method_in_same_route_declaration() {
        let server = "\
let app = Router::new()
    .route(\"/api/runs\", post(create_run))
    .route(\"/api/users\", get(list_users));
";
        let (_dir, reader) = repo_with_file("server.rs", server);
        let rules = AnchorRules::empty();
        let span = cite(
            "server.rs",
            2,
            3,
            "    .route(\"/api/runs\", post(create_run))\n    .route(\"/api/users\", get(list_users));",
        );
        let verify = |method: &str, path: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    span.clone(),
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };

        // Same-declaration path+method pairs pass.
        assert!(verify("POST", "/api/runs").is_kept());
        assert!(verify("GET", "/api/users").is_kept());

        // Cross-route pairs must not combine path from one route with method
        // from another.
        for (method, path) in [("GET", "/api/runs"), ("POST", "/api/users")] {
            let result = verify(method, path);
            assert_eq!(
                result.drop_record().map(|d| d.drop_reason),
                Some(DropReason::AnchorMismatch),
                "cross-route {method} {path} must fail"
            );
        }

        // A standalone method token outside any route declaration cannot
        // combine with a matching path inside one.
        let mixed = "\
let app = Router::new()
    .route(\"/api/runs\", post(create_run));
async fn get() {}
";
        let (_dir, reader) = repo_with_file("mixed.rs", mixed);
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                cite(
                    "mixed.rs",
                    2,
                    3,
                    "    .route(\"/api/runs\", post(create_run));\nasync fn get() {}",
                ),
                AnchorTarget::operation("GET", "/api/runs"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn identifier_anchor_unicode_boundaries() {
        let (_dir, reader) =
            repo_with_file("main.rs", "let caféid = 1;\nlet id = 2;\nlet café = 3;\n");
        let rules = AnchorRules::empty();
        let verify = |line: u32, snippet: &str, name: &str| {
            reader.verify_element_citation(
                &request(
                    "schema",
                    ElementKind::RequestField,
                    "/properties",
                    cite("main.rs", line, line, snippet),
                    AnchorTarget::identifier(name),
                ),
                &rules,
            )
        };

        // `id` inside `caféid` has no left boundary because `é` is
        // alphanumeric.
        let result = verify(1, "let caféid = 1;", "id");
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
        // Standalone `id` still anchors.
        assert!(verify(2, "let id = 2;", "id").is_kept());
        // Unicode identifiers themselves anchor on their own boundaries.
        assert!(verify(3, "let café = 3;", "café").is_kept());
        let result = verify(3, "let café = 3;", "caf");
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // Numeric status literals also use Unicode identifier boundaries.
        let (_dir, reader) = repo_with_file("status.rs", "let x = 1_200;\nlet y = 200;\n");
        let verify_status = |line: u32, snippet: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::StatusCode,
                    "/responses/200",
                    cite("status.rs", line, line, snippet),
                    AnchorTarget::status_code(200),
                ),
                &rules,
            )
        };
        let result = verify_status(1, "let x = 1_200;");
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
        assert!(verify_status(2, "let y = 200;").is_kept());
    }

    #[test]
    fn rust_key_value_lookups_anchor_parameters_only() {
        let rules = AnchorRules::empty();
        let matches = |kind: ElementKind, text: &str, name: &str, language: AnchorLanguage| {
            rules.matches_in(kind, &AnchorTarget::identifier(name), text, language)
        };
        let param =
            |text: &str, name: &str| matches(ElementKind::Param, text, name, AnchorLanguage::Rust);

        // The wire name differs from the local variable it is bound to.
        let handler = "let limit = q\n    .split('&')\n    \
                       .find_map(|kv| kv.strip_prefix(\"max=\"))\n    .unwrap_or(1);";
        assert!(param(handler, "max"));
        assert!(param("kv.strip_prefix(\"page-size=\")", "page-size"));
        assert!(param("kv\n  .strip_prefix(\n    \"max=\",\n  )", "max"));

        // Only the exact `<name>=` key of a `.strip_prefix` method call counts.
        for text in [
            "kv.strip_prefix(\"max\")",
            "kv.strip_prefix(\"max==\")",
            "kv.strip_prefix(\"climax=\")",
            "kv.strip_prefix(\"max=1\")",
            "kv.strip_suffix(\"max=\")",
            "kv.my_strip_prefix(\"max=\")",
            "strip_prefix(\"max=\")",
            "kv.strip_prefix(\"max=\", 1)",
            "error!(\"max=\")",
            "error!(\"kv.strip_prefix(max=)\")",
            "let s = r#\"kv.strip_prefix(\"max=\")\"#;",
        ] {
            assert!(!param(text, "max"), "{text} must not anchor");
        }

        // Never a schema field or header, and never in another language.
        let lookup = "kv.strip_prefix(\"max=\")";
        for kind in [
            ElementKind::RequestField,
            ElementKind::ResponseField,
            ElementKind::Header,
        ] {
            assert!(!matches(kind, lookup, "max", AnchorLanguage::Rust));
        }
        for language in [
            AnchorLanguage::Python,
            AnchorLanguage::Go,
            AnchorLanguage::JavaScript,
        ] {
            assert!(!matches(ElementKind::Param, lookup, "max", language));
        }
    }

    #[test]
    fn rust_key_value_lookup_in_a_comment_does_not_anchor() {
        let source = "// kv.strip_prefix(\"max=\")\nlet v = kv.strip_prefix(\"max=\");\n";
        let (_dir, reader) = repo_with_file("server.rs", source);
        let kept = |line: u32, snippet: &str| {
            reader
                .verify_element_citation(
                    &request(
                        "route",
                        ElementKind::Param,
                        "/parameters/0",
                        cite("server.rs", line, line, snippet),
                        AnchorTarget::identifier("max"),
                    ),
                    &AnchorRules::empty(),
                )
                .is_kept()
        };
        assert!(!kept(1, "// kv.strip_prefix(\"max=\")"));
        assert!(kept(2, "let v = kv.strip_prefix(\"max=\");"));
    }

    #[test]
    fn ordinary_string_literals_and_bare_renames_do_not_anchor() {
        let server = "\
error!(\"id\");
log::info!(\"processing id and more\");
error!(\"id: missing\");
let id = 1;
";
        let (_dir, reader) = repo_with_file("server.rs", server);
        let rules = AnchorRules::empty();
        let verify = |line: u32, snippet: &str, name: &str| {
            reader.verify_element_citation(
                &request(
                    "schema",
                    ElementKind::RequestField,
                    "/properties",
                    cite("server.rs", line, line, snippet),
                    AnchorTarget::identifier(name),
                ),
                &rules,
            )
        };

        for (line, snippet) in [
            (1, "error!(\"id\");"),
            (2, "log::info!(\"processing id and more\");"),
            (3, "error!(\"id: missing\");"),
        ] {
            let result = verify(line, snippet, "id");
            assert_eq!(
                result.drop_record().map(|d| d.drop_reason),
                Some(DropReason::AnchorMismatch),
                "ordinary string literal on line {line} must not anchor"
            );
        }
        // Real code identifier still anchors.
        assert!(verify(4, "let id = 1;", "id").is_kept());

        // Bare `rename = "x"` outside a serde attribute is not serialization
        // evidence; a preserved `#[serde(rename = "x")]` still is.
        let bare = "let rename = \"x\";\n";
        let (_dir, reader) = repo_with_file("model.rs", bare);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/x",
                cite("model.rs", 1, 1, bare.trim_end()),
                AnchorTarget::identifier("x"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        let serde = "#[serde(rename = \"x\")]\nstruct S;\n";
        let (_dir, reader) = repo_with_file("model.rs", serde);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/x",
                cite("model.rs", 1, 1, "#[serde(rename = \"x\")]"),
                AnchorTarget::identifier("x"),
            ),
            &rules,
        );
        assert!(result.is_kept(), "{result:?}");

        // Non-serde attribute text is stripped by rule 4 and never anchors.
        let non_serde = "#[allow(rename = \"x\")]\nstruct S;\n";
        let (_dir, reader) = repo_with_file("model.rs", non_serde);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/x",
                cite("model.rs", 1, 1, "#[allow(rename = \"x\")]"),
                AnchorTarget::identifier("x"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn ref_targets_anchor_through_identifier_rules() {
        let rust = "async fn post_run(Json(req): Json<CreateRunRequest>) -> Json<RunSummary> {\n";
        let (_dir, reader) = repo_with_file("server.rs", rust);
        let rules = AnchorRules::empty();
        let citation = cite("server.rs", 1, 1, rust.trim_end());

        let verify = |kind: ElementKind, name: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    kind,
                    "/schema_ref",
                    citation.clone(),
                    AnchorTarget::identifier(name),
                ),
                &rules,
            )
        };

        // `request_body.schema_ref` -> RequestField identifier.
        assert!(verify(ElementKind::RequestField, "CreateRunRequest").is_kept());
        // `responses.*.schema_ref` -> ResponseField identifier.
        assert!(verify(ElementKind::ResponseField, "RunSummary").is_kept());
        // Unknown target schema fails closed.
        let result = verify(ElementKind::ResponseField, "MissingSchema");
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn drop_reason_and_element_kind_as_str_match_model_spellings() {
        assert_eq!(DropReason::FileMissing.as_str(), "fileMissing");
        assert_eq!(DropReason::RangeInvalid.as_str(), "rangeInvalid");
        assert_eq!(DropReason::SpanTooWide.as_str(), "spanTooWide");
        assert_eq!(DropReason::SnippetMismatch.as_str(), "snippetMismatch");
        assert_eq!(DropReason::AnchorMismatch.as_str(), "anchorMismatch");

        assert_eq!(ElementKind::Operation.as_str(), "operation");
        assert_eq!(ElementKind::Param.as_str(), "param");
        assert_eq!(ElementKind::RequestField.as_str(), "requestField");
        assert_eq!(ElementKind::ResponseField.as_str(), "responseField");
        assert_eq!(ElementKind::StatusCode.as_str(), "statusCode");
        assert_eq!(ElementKind::Header.as_str(), "header");
        assert_eq!(ElementKind::Security.as_str(), "security");
        assert_eq!(ElementKind::Description.as_str(), "description");
    }

    #[test]
    fn citation_to_json_string_escapes_and_round_trips() {
        let citation = Citation {
            file: "sim/src/ma\"in.rs".to_owned(),
            start_line: 3,
            end_line: 5,
            snippet: "line\tone\nline \"two\" \\ end\u{0001}".to_owned(),
        };
        let json = citation_to_json_string(&citation);
        assert_eq!(
            json,
            "{\"file\":\"sim/src/ma\\\"in.rs\",\"start_line\":3,\"end_line\":5,\"snippet\":\"line\\tone\\nline \\\"two\\\" \\\\ end\\u0001\"}"
        );
        let value: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
        assert_eq!(value["file"], "sim/src/ma\"in.rs");
        assert_eq!(value["start_line"], 3);
        assert_eq!(value["end_line"], 5);
        assert_eq!(value["snippet"], "line\tone\nline \"two\" \\ end\u{0001}");
    }

    #[test]
    fn dropped_element_converts_to_store_drop_record() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let rules = AnchorRules::empty();
        let citation = cite("main.rs", 1, 1, "fn handler() {");
        let result = reader.verify_element_citation(
            &request(
                "route:GET /api/runs",
                ElementKind::ResponseField,
                "/components/schemas/Run/properties/missing",
                citation.clone(),
                AnchorTarget::identifier("missing"),
            ),
            &rules,
        );
        let dropped = match result {
            ElementResult::Dropped(dropped) => dropped,
            other => panic!("expected drop: {other:?}"),
        };
        let record = dropped.into_drop_record("2026-12-16T00:00:00Z");
        assert_eq!(
            record,
            DropRecord::new(
                "route:GET /api/runs",
                "responseField",
                "/components/schemas/Run/properties/missing",
                "anchorMismatch",
                citation_to_json_string(&citation),
                "2026-12-16T00:00:00Z",
            )
        );

        // Uncited description drops are loggable with a null citation.
        let denied = reader.verify_description("route:GET /api/runs", "/description", false);
        let dropped = match denied {
            ElementResult::Dropped(dropped) => dropped,
            other => panic!("expected description drop: {other:?}"),
        };
        let record = dropped.into_drop_record("2026-12-16T00:00:00Z");
        assert_eq!(record.task_id, "route:GET /api/runs");
        assert_eq!(record.element_kind, "description");
        assert_eq!(record.pointer, "/description");
        assert_eq!(record.drop_reason, "anchorMismatch");
        assert_eq!(record.citation_json, "null");
        assert_eq!(record.created_at, "2026-12-16T00:00:00Z");
        assert_eq!(record.id, None);
    }

    #[test]
    fn anchor_target_parse_and_kind_mismatch_fail_closed() {
        assert_eq!(
            AnchorTarget::parse_for_kind(ElementKind::Operation, "POST /api/runs", false),
            Some(AnchorTarget::operation("POST", "/api/runs"))
        );
        assert_eq!(
            AnchorTarget::parse_for_kind(ElementKind::Operation, "get /api/runs", false),
            Some(AnchorTarget::operation("get", "/api/runs"))
        );
        assert_eq!(
            AnchorTarget::parse_for_kind(ElementKind::Operation, "GET", false),
            None
        );
        assert_eq!(
            AnchorTarget::parse_for_kind(ElementKind::Operation, "GET /x extra", false),
            None
        );
        // Malformed methods and paths are rejected.
        for malformed in [
            "G3T /api/runs",
            "POST api/runs",
            "POST relative",
            "/api/runs",
            "POST\n/api/runs",
        ] {
            assert_eq!(
                AnchorTarget::parse_for_kind(ElementKind::Operation, malformed, false),
                None,
                "operation target {malformed:?} must be rejected"
            );
        }
        assert_eq!(
            AnchorTarget::parse_for_kind(ElementKind::RequestField, "runSummary", false),
            Some(AnchorTarget::identifier("runSummary"))
        );
        assert_eq!(
            AnchorTarget::parse_for_kind(ElementKind::Header, "X-Request-ID", false),
            Some(AnchorTarget::identifier("X-Request-ID"))
        );
        assert_eq!(
            AnchorTarget::parse_for_kind(ElementKind::RequestField, "字段", false),
            Some(AnchorTarget::identifier("字段"))
        );
        for malformed in ["", "field name", "$ref", "---", "field\nname", "a.b"] {
            assert_eq!(
                AnchorTarget::parse_for_kind(ElementKind::RequestField, malformed, false),
                None,
                "identifier target {malformed:?} must be rejected"
            );
        }
        assert_eq!(
            AnchorTarget::parse_for_kind(ElementKind::StatusCode, "404", false),
            Some(AnchorTarget::status_code(404))
        );
        for malformed in ["nope", "+404", "-1", " 404", ""] {
            assert_eq!(
                AnchorTarget::parse_for_kind(ElementKind::StatusCode, malformed, false),
                None,
                "status target {malformed:?} must be rejected"
            );
        }
        assert_eq!(
            AnchorTarget::parse_for_kind(ElementKind::Security, "bearer", false),
            Some(AnchorTarget::security())
        );
        assert_eq!(
            AnchorTarget::parse_for_kind(ElementKind::Description, "summary", true),
            Some(AnchorTarget::description(true))
        );

        let rules = AnchorRules::empty();
        assert!(!rules.matches(
            ElementKind::StatusCode,
            &AnchorTarget::identifier("404"),
            "404"
        ));
        assert!(!rules.matches(
            ElementKind::RequestField,
            &AnchorTarget::status_code(404),
            "404"
        ));
        assert!(!identifier_anchor_matches("field_x", ""));
        assert!(!operation_anchor_matches("get()", "", "/x"));
    }

    #[test]
    fn python_const_resolver_folds_multiline_concat_fstrings_and_last_wins() {
        let source = r#"
API_BASE = (
    "/api/"
    "multi"
)
API_BASE = "/api/new"
PATH = API_BASE + "/things"
FSTR = f"{API_BASE}/f"
IMPLICIT = "/a" "/b"
NONSTR = 42
"#;
        let maps = build_python_const_maps(&[("pkg/mod.py".to_owned(), source.to_owned())]);
        let consts = &maps[0];
        assert_eq!(consts.get("API_BASE").map(String::as_str), Some("/api/new"));
        assert_eq!(
            consts.get("PATH").map(String::as_str),
            Some("/api/new/things")
        );
        assert_eq!(consts.get("FSTR").map(String::as_str), Some("/api/new/f"));
        assert_eq!(consts.get("IMPLICIT").map(String::as_str), Some("/a/b"));
        assert!(!consts.contains_key("NONSTR"));
    }

    #[test]
    fn python_const_resolver_follows_imports_and_prefers_user_const() {
        let sources = vec![
            (
                "homeassistant/const.py".to_owned(),
                "URL_API_STATES = \"/api/custom-states\"\nURL_API_COMPONENTS = \"/api/custom-components\"\nURL_API_STATES_ENTITY = 42\n".to_owned(),
            ),
            ("pkg/__init__.py".to_owned(), String::new()),
            (
                "pkg/consts.py".to_owned(),
                "API_BASE = \"/api\"\nAPI_PATH = API_BASE + \"/things\"\n".to_owned(),
            ),
            (
                "pkg/views.py".to_owned(),
                "from homeassistant.const import URL_API_STATES, URL_API_COMPONENTS, URL_API_STATES_ENTITY\nfrom .consts import API_PATH\nurl = API_PATH\nstates = URL_API_STATES\ncomponents = URL_API_COMPONENTS\nentity = URL_API_STATES_ENTITY\n".to_owned(),
            ),
        ];
        let maps = build_python_const_maps(&sources);
        let views = &maps[3];
        assert_eq!(views.get("url").map(String::as_str), Some("/api/things"));
        assert_eq!(
            views.get("states").map(String::as_str),
            Some("/api/custom-states")
        );
        assert_eq!(
            views.get("components").map(String::as_str),
            Some("/api/custom-components")
        );
        // User const.py defines URL_API_STATES_ENTITY as a non-string: the
        // built-in table must not be substituted.
        assert!(!views.contains_key("entity"));
    }

    #[test]
    fn python_const_resolver_uses_builtin_when_user_const_absent() {
        let source = "from homeassistant.const import URL_API_STATES\nurl = URL_API_STATES\n";
        let maps = build_python_const_maps(&[("components/view.py".to_owned(), source.to_owned())]);
        assert_eq!(maps[0].get("url").map(String::as_str), Some("/api/states"));
    }

    #[test]
    fn python_const_resolver_loads_repo_imports_for_the_reader() {
        let dir = tempdir().expect("tempdir");
        let files = [
            ("pkg/__init__.py", ""),
            (
                "pkg/consts.py",
                "API_BASE = \"/api\"\nAPI_PATH = API_BASE + \"/things\"\n",
            ),
            (
                "pkg/views.py",
                "from .consts import API_PATH\nurl = API_PATH\n",
            ),
        ];
        for (rel, content) in files {
            let path = dir.path().join(rel);
            fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            fs::write(path, content).expect("write");
        }
        let cited = fs::read_to_string(dir.path().join("pkg/views.py")).expect("read");
        let consts = resolve_python_consts_for_repo(dir.path(), "pkg/views.py", &cited);
        assert_eq!(consts.get("url").map(String::as_str), Some("/api/things"));
    }

    #[test]
    fn operation_anchor_scopes_python_ha_classes() {
        let python = "\
class RunsView(HomeAssistantView):
    url = \"/api/runs\"
    requires_auth = True

    async def post(self, request):
        return self.json({})

class UsersView(HomeAssistantView):
    url = \"/api/users\"
    requires_auth = True

    async def get(self, request):
        return self.json([])
";
        let (_dir, reader) = repo_with_file("view.py", python);
        let rules = AnchorRules::empty();
        let span = cite("view.py", 1, 13, python.trim_end());
        let verify = |method: &str, path: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    span.clone(),
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };

        // Same-class path + method pairs pass.
        assert!(verify("POST", "/api/runs").is_kept());
        assert!(verify("GET", "/api/users").is_kept());

        // Path and method from different classes must never combine.
        for (method, path) in [("GET", "/api/runs"), ("POST", "/api/users")] {
            let result = verify(method, path);
            assert_eq!(
                result.drop_record().map(|d| d.drop_reason),
                Some(DropReason::AnchorMismatch),
                "cross-class {method} {path} must fail"
            );
        }
    }

    #[test]
    fn operation_anchor_matches_fastapi_decorators() {
        let python = "\
@router.get(\"/items\", response_model=ItemsPublic)
async def read_items() -> ItemsPublic:
    return ItemsPublic(data=[], count=0)

@router.post(\"/items\", status_code=status.HTTP_201_CREATED)
def create_item(item: ItemCreate) -> ItemPublic:
    return ItemPublic(id=1, title=item.title)
";
        let (_dir, reader) = repo_with_file("routes.py", python);
        let rules = AnchorRules::empty();
        let span = cite("routes.py", 1, 7, python.trim_end());
        let verify = |method: &str, path: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    span.clone(),
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };
        assert!(verify("GET", "/items").is_kept());
        assert!(verify("POST", "/items").is_kept());
        // A prefix from another file is a suffix of the emitted path.
        assert!(verify("GET", "/api/v1/items").is_kept());
        for (method, path) in [
            ("DELETE", "/items"),
            ("GET", "/other"),
            ("GET", "/item"),
            ("POST", "/api/v1/users"),
        ] {
            let result = verify(method, path);
            assert_eq!(
                result.drop_record().map(|drop| drop.drop_reason),
                Some(DropReason::AnchorMismatch),
                "{method} {path} must not anchor"
            );
        }

        // The decorator inside a string literal never anchors.
        let quoted = "DOC = '@app.get(\"/fake\")'\n";
        let (_dir, reader) = repo_with_file("quoted.py", quoted);
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                cite("quoted.py", 1, 1, quoted.trim_end()),
                AnchorTarget::operation("GET", "/fake"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|drop| drop.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn operation_anchor_matches_fastapi_non_ascii_callee_without_panicking() {
        // `ràuter` contains a multi-byte identifier character; scanning it by
        // bytes would slice inside `à` and panic.
        let python = "@ràuter.get(\"/café\")\nasync def café() -> dict:\n    return {}\n";
        let (_dir, reader) = repo_with_file("routes.py", python);
        let rules = AnchorRules::empty();
        let span = cite("routes.py", 1, 3, python.trim_end());
        for (method, path) in [("GET", "/café"), ("GET", "/api/café")] {
            let result = reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    span.clone(),
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            );
            assert!(result.is_kept(), "{method} {path}: {result:?}");
        }
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                span,
                AnchorTarget::operation("POST", "/café"),
            ),
            &rules,
        );
        assert!(result.drop_record().is_some());
    }

    #[test]
    fn operation_anchor_matches_fastapi_api_route_and_multiline_decorator() {
        let python = "\
@app.api_route(
    \"/runs\",
    methods=[\"GET\", \"POST\"],
)
async def runs() -> dict:
    return {}

@router.get(
    path=\"/root\",
)
async def root() -> dict:
    return {}
";
        let (_dir, reader) = repo_with_file("routes.py", python);
        let rules = AnchorRules::empty();
        let verify = |span: Citation, method: &str, path: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    span,
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };
        let first = cite(
            "routes.py",
            1,
            5,
            "@app.api_route(\n    \"/runs\",\n    methods=[\"GET\", \"POST\"],\n)\nasync def runs() -> dict:",
        );
        assert!(verify(first.clone(), "GET", "/runs").is_kept());
        assert!(verify(first.clone(), "POST", "/runs").is_kept());
        assert!(verify(first, "DELETE", "/runs").drop_record().is_some());

        let second = cite(
            "routes.py",
            8,
            11,
            "@router.get(\n    path=\"/root\",\n)\nasync def root() -> dict:",
        );
        assert!(verify(second.clone(), "GET", "/root").is_kept());
        assert!(verify(second, "POST", "/root").drop_record().is_some());
    }

    #[test]
    fn operation_anchor_matches_fastapi_fstring_paths() {
        let python = "\
@app.get(f\"{API_PREFIX}/health\")
async def health() -> dict:
    return {}

@app.get(
    f\"{API_PREFIX}/projects/{{project_id}}\",
)
async def project(project_id: str) -> dict:
    return {}
";
        let (_dir, reader) = repo_with_file("routes.py", python);
        let rules = AnchorRules::empty();
        let verify = |span: Citation, method: &str, path: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    span,
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };
        let health = cite(
            "routes.py",
            1,
            3,
            "@app.get(f\"{API_PREFIX}/health\")\nasync def health() -> dict:\n    return {}",
        );
        assert!(verify(health.clone(), "GET", "/api/v1/health").is_kept());
        assert!(verify(health.clone(), "GET", "/health").is_kept());
        assert!(
            verify(health, "GET", "/api/v1/healthz")
                .drop_record()
                .is_some()
        );
        let project = cite(
            "routes.py",
            5,
            9,
            "@app.get(\n    f\"{API_PREFIX}/projects/{{project_id}}\",\n)\nasync def project(project_id: str) -> dict:\n    return {}",
        );
        assert!(verify(project.clone(), "GET", "/api/v1/projects/{project_id}").is_kept());
        assert!(
            verify(project, "GET", "/api/v1/projects/7")
                .drop_record()
                .is_some()
        );
    }

    fn go_status_symbols(code: u16) -> &'static [&'static str] {
        match code {
            200 => &["http.StatusOK"],
            201 => &["http.StatusCreated"],
            400 => &["http.StatusBadRequest"],
            404 => &["http.StatusNotFound"],
            _ => &[],
        }
    }

    const GO_IMPLICIT_OK: &[&str] = &["w.Write(", "json.NewEncoder("];

    fn go_rules() -> AnchorRules<'static> {
        static SYMBOLS: fn(u16) -> &'static [&'static str] = go_status_symbols;
        AnchorRules::new(SYMBOLS, GO_IMPLICIT_OK)
    }

    #[test]
    fn operation_anchor_matches_go_nethttp_and_chi_registrations() {
        let go = "\
package main

func routes() {
    mux := http.NewServeMux()
    mux.HandleFunc(\"GET /api/users/{id}\", getUser)
    mux.Handle(\"POST /api/users\", createUser)
    http.HandleFunc(\"/legacy\", legacy)
    r := chi.NewRouter()
    r.Get(\"/api/runs/{id}\", getRun)
    r.Route(\"/items\", func(r chi.Router) {
        r.Post(\"/\", createItem)
    })
}
";
        let (_dir, reader) = repo_with_file("routes.go", go);
        let rules = AnchorRules::empty();
        let verify = |method: &str, path: &str, citation: &Citation| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    citation.clone(),
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };
        let span = |start: u32, end: u32| {
            let lines: Vec<&str> = go.lines().collect();
            cite(
                "routes.go",
                start,
                end,
                &lines[start as usize - 1..end as usize].join("\n"),
            )
        };

        assert!(verify("GET", "/api/users/{id}", &span(5, 5)).is_kept());
        assert!(verify("POST", "/api/users", &span(6, 6)).is_kept());
        // A method-less net/http pattern matches every method.
        assert!(verify("GET", "/legacy", &span(7, 7)).is_kept());
        assert!(verify("DELETE", "/legacy", &span(7, 7)).is_kept());
        // A mounted prefix is a suffix of the emitted path.
        assert!(verify("GET", "/v1/api/runs/{id}", &span(9, 9)).is_kept());
        // A chi Route prefix plus a local root registration.
        assert!(verify("POST", "/items/", &span(10, 12)).is_kept());

        for (method, path, lines) in [
            ("POST", "/api/users/{id}", (5, 5)),
            ("GET", "/api/users", (5, 5)),
            ("GET", "/api/runs", (9, 9)),
            ("POST", "/items", (10, 12)),
        ] {
            let result = verify(method, path, &span(lines.0, lines.1));
            assert_eq!(
                result.drop_record().map(|drop| drop.drop_reason),
                Some(DropReason::AnchorMismatch),
                "{method} {path} must not anchor"
            );
        }
    }

    #[test]
    fn operation_anchor_go_matches_constant_pattern_expressions() {
        let go = "\
package main

const (
    startPath          = \"/start\"
    RouteDeleteAccount = \"POST /api/account/deletion\"
)

func routes() {
    mux.HandleFunc(\"GET \"+startPath, handler)
    mux.Handle(RouteDeleteAccount, handler)
    mux.Handle(\"/api/\"+resource, handler)
    mux.HandleFunc(\"GET \"+buildPath(), handler)
}
";
        let (_dir, reader) = repo_with_file("routes.go", go);
        let rules = AnchorRules::empty();
        let verify = |method: &str, path: &str, start: u32, end: u32| {
            let lines: Vec<&str> = go.lines().collect();
            let citation = cite(
                "routes.go",
                start,
                end,
                &lines[start as usize - 1..end as usize].join("\n"),
            );
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    citation,
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };

        // Literal chunks anchor the method and the known path fragments.
        assert!(verify("GET", "/start", 9, 9).is_kept());
        assert!(verify("GET", "/api/items", 11, 11).is_kept());
        // A constant operand is opaque but still a registration.
        assert!(verify("POST", "/api/account/deletion", 10, 10).is_kept());
        for (method, path, line) in [
            ("POST", "/start", 9),
            ("GET", "/other", 11),
            // A call operand is not a constant concatenation: fail closed.
            ("GET", "/built", 12),
        ] {
            let result = verify(method, path, line, line);
            assert_eq!(
                result.drop_record().map(|drop| drop.drop_reason),
                Some(DropReason::AnchorMismatch),
                "{method} {path} must not anchor"
            );
        }
    }

    #[test]
    fn operation_anchor_go_requires_a_wildcard_for_literal_gaps() {
        // Adjacent literal chunks may not skip source text.
        assert!(go_operation_anchor_matches(
            "mux.HandleFunc(\"GET /a\"+\"/b\", h)",
            "GET",
            "/a/b"
        ));
        assert!(!go_operation_anchor_matches(
            "mux.HandleFunc(\"GET /a\"+\"/b\", h)",
            "GET",
            "/aX/b"
        ));
        // A constant operand between chunks justifies a gap.
        assert!(go_operation_anchor_matches(
            "mux.HandleFunc(\"GET \"+suffix, h)",
            "GET",
            "/aX/b"
        ));
        // Method-less Handle form still anchors after the operation method.
        assert!(go_operation_anchor_matches(
            "mux.Handle(\"/api/\"+resource, h)",
            "GET",
            "/api/items"
        ));
    }

    #[test]
    fn operation_anchor_go_ignores_comments_and_raw_strings() {
        let go = "\
package main

// mux.HandleFunc(\"GET /fake\", h)
var doc = `
mux.HandleFunc(\"GET /raw\", h)
`
func real() {
    mux.HandleFunc(\"GET /real\", h)
}
";
        let (_dir, reader) = repo_with_file("routes.go", go);
        let rules = AnchorRules::empty();
        let verify = |method: &str, path: &str, start: u32, end: u32| {
            let lines: Vec<&str> = go.lines().collect();
            let citation = cite(
                "routes.go",
                start,
                end,
                &lines[start as usize - 1..end as usize].join("\n"),
            );
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    citation,
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };
        assert!(verify("GET", "/real", 8, 8).is_kept());
        for (path, lines) in [("/fake", (3, 3)), ("/raw", (4, 6))] {
            let result = verify("GET", path, lines.0, lines.1);
            assert_eq!(
                result.drop_record().map(|drop| drop.drop_reason),
                Some(DropReason::AnchorMismatch),
                "{path} inside a comment or raw string must not anchor"
            );
        }
    }

    #[test]
    fn status_anchor_matches_go_symbols_and_implicit_ok_markers() {
        let go = "\
func handler(w http.ResponseWriter, r *http.Request) {
    w.WriteHeader(http.StatusNotFound)
    json.NewEncoder(w).Encode(map[string]string{\"error\": \"missing\"})
}
";
        let (_dir, reader) = repo_with_file("handler.go", go);
        let rules = go_rules();
        let verify = |code: u16, start: u32, end: u32| {
            let lines: Vec<&str> = go.lines().collect();
            let citation = cite(
                "handler.go",
                start,
                end,
                &lines[start as usize - 1..end as usize].join("\n"),
            );
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::StatusCode,
                    "/responses",
                    citation,
                    AnchorTarget::status_code(code),
                ),
                &rules,
            )
        };
        assert!(verify(404, 1, 4).is_kept());
        assert!(verify(200, 1, 4).is_kept());
        assert!(verify(400, 1, 4).drop_record().is_some());
    }

    #[test]
    fn go_comment_stripping_keeps_strings_and_raw_string_contents() {
        let go = "r.Get(\"/x\") // r.Get(\"/hidden\")\n/* r.Post(\"/block\") */\nr.Get(\"/y\")\nvar q = `// raw`\n";
        let stripped = strip_comments_in(go, AnchorLanguage::Go);
        assert_eq!(stripped, "r.Get(\"/x\")\n\nr.Get(\"/y\")\nvar q = `// raw`");
    }

    #[test]
    fn rust_lifetime_does_not_swallow_following_json_key() {
        let rust = "\
async fn handler(s: &'static str) -> Json<Run> {
    Json(json!({\"field\": 1}))
}
";
        let (_dir, reader) = repo_with_file("server.rs", rust);
        let rules = AnchorRules::empty();
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field",
                cite("server.rs", 1, 3, rust.trim_end()),
                AnchorTarget::identifier("field"),
            ),
            &rules,
        );
        assert!(result.is_kept(), "{result:?}");

        // A closed char literal on the same line still parses as a string and
        // does not swallow the following key either.
        let with_char = "\
let c = 'x';
let data = json!({\"field\": 1});
";
        let (_dir, reader) = repo_with_file("server.rs", with_char);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field",
                cite("server.rs", 1, 2, with_char.trim_end()),
                AnchorTarget::identifier("field"),
            ),
            &rules,
        );
        assert!(result.is_kept(), "{result:?}");
    }

    #[test]
    fn route_inside_string_literal_does_not_anchor_operation() {
        let python = "doc = '.route(\"/api/runs\", get(handler))'\n";
        let (_dir, reader) = repo_with_file("view.py", python);
        let rules = AnchorRules::empty();
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                cite("view.py", 1, 1, python.trim_end()),
                AnchorTarget::operation("GET", "/api/runs"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // Double-quoted string variant fails closed as well.
        let rust = "let doc = \".route(\\\"/api/runs\\\", get(handler))\";\n";
        let (_dir, reader) = repo_with_file("doc.rs", rust);
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                cite("doc.rs", 1, 1, rust.trim_end()),
                AnchorTarget::operation("GET", "/api/runs"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn handler_identifier_does_not_satisfy_method_token() {
        let server = "let app = Router::new().route(\"/api/runs\", get(post));\n";
        let (_dir, reader) = repo_with_file("server.rs", server);
        let rules = AnchorRules::empty();
        let citation = cite("server.rs", 1, 1, server.trim_end());

        // `post` here is a handler argument, not method call syntax.
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                citation.clone(),
                AnchorTarget::operation("POST", "/api/runs"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // The actual `get(` call still anchors GET.
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                citation,
                AnchorTarget::operation("GET", "/api/runs"),
            ),
            &rules,
        );
        assert!(result.is_kept(), "{result:?}");
    }

    #[test]
    fn route_lifetime_and_unterminated_declarations_stay_scoped() {
        let rules = AnchorRules::empty();

        // A lifetime inside the first `.route(...)` must not make its paren
        // scan fail and swallow the second route into one slice.
        let server = "\
let app = Router::new()
    .route(\"/api/runs\", post(handler::<State<'a>>))
    .route(\"/api/users\", get(list_users));
";
        let (_dir, reader) = repo_with_file("server.rs", server);
        let span = cite(
            "server.rs",
            2,
            3,
            "    .route(\"/api/runs\", post(handler::<State<'a>>))\n    .route(\"/api/users\", get(list_users));",
        );
        let verify = |method: &str, path: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    span.clone(),
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };
        assert!(verify("POST", "/api/runs").is_kept());
        assert!(verify("GET", "/api/users").is_kept());
        assert_eq!(
            verify("GET", "/api/runs")
                .drop_record()
                .map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // An unterminated `.route(` declaration is discarded rather than
        // extending to the end of the span and re-enabling cross-route combos.
        let broken = "\
let app = Router::new()
    .route(\"/api/runs\", post(create_run)
    .route(\"/api/users\", get(list_users));
";
        let (_dir, reader) = repo_with_file("broken.rs", broken);
        let span = cite(
            "broken.rs",
            2,
            3,
            "    .route(\"/api/runs\", post(create_run)\n    .route(\"/api/users\", get(list_users));",
        );
        let verify = |method: &str, path: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    span.clone(),
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };
        assert_eq!(
            verify("GET", "/api/runs")
                .drop_record()
                .map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
        assert!(verify("GET", "/api/users").is_kept());
        assert_eq!(
            verify("POST", "/api/users")
                .drop_record()
                .map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn serde_rename_ignores_text_inside_attribute_strings() {
        let rules = AnchorRules::empty();
        let attr = "#[serde(alias = \"rename = 'field'\")]\nstruct S;\n";
        let (_dir, reader) = repo_with_file("model.rs", attr);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field",
                cite("model.rs", 1, 1, "#[serde(alias = \"rename = 'field'\")]"),
                AnchorTarget::identifier("field"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // A real `rename = "..."` value still anchors.
        let real = "#[serde(rename = \"field\")]\nstruct S;\n";
        let (_dir, reader) = repo_with_file("model.rs", real);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field",
                cite("model.rs", 1, 1, "#[serde(rename = \"field\")]"),
                AnchorTarget::identifier("field"),
            ),
            &rules,
        );
        assert!(result.is_kept(), "{result:?}");
    }

    #[test]
    fn operation_fallback_without_class_header_is_block_scoped_and_fail_closed() {
        let rules = AnchorRules::empty();

        // Class headers omitted: two `url =` assignments in one span are
        // ambiguous multi-view content, so the fallback fails closed.
        let omitted = "\
    url = \"/api/runs\"
    async def post(self, request):
        return self.json({})

    url = \"/api/users\"
    async def get(self, request):
        return self.json([])
";
        let (_dir, reader) = repo_with_file("view.py", omitted);
        let span = cite("view.py", 1, 7, omitted.trim_end());
        let verify = |method: &str, path: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    span.clone(),
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };
        assert_eq!(
            verify("GET", "/api/runs")
                .drop_record()
                .map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
        // Fail closed for every combination when multiple url assignments
        // appear without a class header.
        for (method, path) in [
            ("POST", "/api/runs"),
            ("GET", "/api/users"),
            ("POST", "/api/users"),
        ] {
            assert_eq!(
                verify(method, path).drop_record().map(|d| d.drop_reason),
                Some(DropReason::AnchorMismatch),
                "{method} {path} should fail closed"
            );
        }

        // Single indentation block without a class header: path + method in
        // the same block anchor normally.
        let single = "\
    url = \"/api/runs\"
    requires_auth = True

    async def post(self, request):
        return self.json({})
";
        let (_dir, reader) = repo_with_file("view.py", single);
        let span = cite("view.py", 1, 5, single.trim_end());
        let verify = |method: &str, path: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    span.clone(),
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };
        assert!(verify("POST", "/api/runs").is_kept());
        assert_eq!(
            verify("GET", "/api/runs")
                .drop_record()
                .map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn lifetime_single_quote_pairing_stays_fail_closed() {
        let rules = AnchorRules::empty();

        // Cross-route repro: lifetime in route 1 must not pair with the
        // apostrophe in `g('x')` and make route 2's method leak.
        let server = "let app = Router::new(); .route(\"/api/runs\", get(h::<'a>)); .route(\"/api/users\", post(p)); g('x')\n";
        let (_dir, reader) = repo_with_file("server.rs", server);
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                cite("server.rs", 1, 1, server.trim_end()),
                AnchorTarget::operation("GET", "/api/users"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // False-negative repro: a lifetime before a json key must not swallow
        // the key.
        let lifetime = "let m: &'a str = json!({\"field\": 1}); let q = 'x';\n";
        let (_dir, reader) = repo_with_file("model.rs", lifetime);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field",
                cite("model.rs", 1, 1, lifetime.trim_end()),
                AnchorTarget::identifier("field"),
            ),
            &rules,
        );
        assert!(result.is_kept(), "{result:?}");

        // False-negative repro: an apostrophe inside a double-quoted string
        // after a lifetime must not break the following json key.
        let apostrophe = "let m: &'a str = \"it's\"; let data = json!({\"field\": 1});\n";
        let (_dir, reader) = repo_with_file("model.rs", apostrophe);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field",
                cite("model.rs", 1, 1, apostrophe.trim_end()),
                AnchorTarget::identifier("field"),
            ),
            &rules,
        );
        assert!(result.is_kept(), "{result:?}");

        // Plausible single-quoted literals still work (Python dict keys).
        let python = "data = {'field_name': 1, 'hello world': 2}\n";
        let (_dir, reader) = repo_with_file("view.py", python);
        for name in ["field_name", "hello world"] {
            let result = reader.verify_element_citation(
                &request(
                    "schema",
                    ElementKind::ResponseField,
                    "/properties",
                    cite("view.py", 1, 1, python.trim_end()),
                    AnchorTarget::identifier(name),
                ),
                &rules,
            );
            assert!(result.is_kept(), "literal {name}: {result:?}");
        }
    }

    #[test]
    fn security_tokens_inside_string_literals_do_not_anchor() {
        let server = "\
let msg = \"requires_auth\";
log::warn!(\"authenticate failed\");
let guard = \"require_write_gate\";
let mw = \"middleware\";
let ok = check_auth(&req);
";
        let (_dir, reader) = repo_with_file("server.rs", server);
        let rules = AnchorRules::empty();
        let verify = |line: u32, snippet: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Security,
                    "/security",
                    cite("server.rs", line, line, snippet),
                    AnchorTarget::security(),
                ),
                &rules,
            )
        };
        for (line, snippet) in [
            (1, "let msg = \"requires_auth\";"),
            (2, "log::warn!(\"authenticate failed\");"),
            (3, "let guard = \"require_write_gate\";"),
            (4, "let mw = \"middleware\";"),
        ] {
            let result = verify(line, snippet);
            assert_eq!(
                result.drop_record().map(|d| d.drop_reason),
                Some(DropReason::AnchorMismatch),
                "string literal on line {line} must not anchor security"
            );
        }
        // Real code guard still anchors.
        assert!(verify(5, "let ok = check_auth(&req);").is_kept());
    }

    #[test]
    fn status_code_tokens_inside_string_literals_do_not_anchor() {
        let server = "\
let msg = \"404 not found\";
let sym = \"StatusCode::NOT_FOUND\";
let ok = \"Json(\";
let num = \"200\";
return (StatusCode::NOT_FOUND, \"not found\");
";
        let (_dir, reader) = repo_with_file("server.rs", server);
        let rules = axum_rules();
        let verify = |line: u32, snippet: &str, code: u16| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::StatusCode,
                    &format!("/responses/{code}"),
                    cite("server.rs", line, line, snippet),
                    AnchorTarget::status_code(code),
                ),
                &rules,
            )
        };
        for (line, snippet, code) in [
            (1, "let msg = \"404 not found\";", 404),
            (2, "let sym = \"StatusCode::NOT_FOUND\";", 404),
            (3, "let ok = \"Json(\";", 200),
            (4, "let num = \"200\";", 200),
        ] {
            let result = verify(line, snippet, code);
            assert_eq!(
                result.drop_record().map(|d| d.drop_reason),
                Some(DropReason::AnchorMismatch),
                "string literal on line {line} must not anchor status {code}"
            );
        }
        // Real code status symbol still anchors.
        assert!(verify(5, "return (StatusCode::NOT_FOUND, \"not found\");", 404).is_kept());
    }

    #[test]
    fn operation_path_ignores_strings_in_handler_bodies() {
        let rules = AnchorRules::empty();

        // `.route(...)` declaration with a closure body containing another
        // path string literal.
        let closure = "\
let app = Router::new().route(
    \"/api/runs\",
    get(move || json!({\"next\": \"/api/users\"})),
);
";
        let (_dir, reader) = repo_with_file("server.rs", closure);
        let span = cite("server.rs", 1, 4, closure.trim_end());
        let verify = |method: &str, path: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    span.clone(),
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };
        assert_eq!(
            verify("GET", "/api/users")
                .drop_record()
                .map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
        assert!(verify("GET", "/api/runs").is_kept());

        // Python class block whose handler body mentions another path string.
        let python_class = "\
class RunsView(HomeAssistantView):
    url = \"/api/runs\"

    async def get(self, request):
        return self.json({\"next\": \"/api/users\"})
";
        let (_dir, reader) = repo_with_file("view.py", python_class);
        let span = cite("view.py", 1, 5, python_class.trim_end());
        let verify = |method: &str, path: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    span.clone(),
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };
        assert_eq!(
            verify("GET", "/api/users")
                .drop_record()
                .map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
        assert!(verify("GET", "/api/runs").is_kept());

        // Python fallback block without a class header, same body string.
        let python_fallback = "\
    url = \"/api/runs\"

    async def get(self, request):
        return self.json({\"next\": \"/api/users\"})
";
        let (_dir, reader) = repo_with_file("view.py", python_fallback);
        let span = cite("view.py", 1, 4, python_fallback.trim_end());
        let verify = |method: &str, path: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    span.clone(),
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };
        assert_eq!(
            verify("GET", "/api/users")
                .drop_record()
                .map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
        assert!(verify("GET", "/api/runs").is_kept());

        // `extra_urls` entries in a class block still anchor.
        let extra = "\
class RunsView(HomeAssistantView):
    url = \"/api/runs\"
    extra_urls = [\"/api/runs/{id}\"]

    async def get(self, request):
        return self.json({})
";
        let (_dir, reader) = repo_with_file("view.py", extra);
        let span = cite("view.py", 1, 6, extra.trim_end());
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                span,
                AnchorTarget::operation("GET", "/api/runs/{id}"),
            ),
            &rules,
        );
        assert!(result.is_kept(), "{result:?}");
    }

    #[test]
    fn unicode_combining_marks_are_identifier_chars() {
        let combining = "let cafe\u{0301}id = 1;\nlet id = 2;\nlet cafe\u{0301} = 3;\n";
        let (_dir, reader) = repo_with_file("main.rs", combining);
        let rules = AnchorRules::empty();
        let verify = |line: u32, snippet: &str, name: &str| {
            reader.verify_element_citation(
                &request(
                    "schema",
                    ElementKind::RequestField,
                    "/properties",
                    cite("main.rs", line, line, snippet),
                    AnchorTarget::identifier(name),
                ),
                &rules,
            )
        };

        // Combining acute (U+0301) is an identifier character, so `id` inside
        // `cafe\u{0301}id` has no left boundary.
        let result = verify(1, "let cafe\u{0301}id = 1;", "id");
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
        // Standalone identifier and the combining-mark identifier still match.
        assert!(verify(2, "let id = 2;", "id").is_kept());
        assert!(verify(3, "let cafe\u{0301} = 3;", "cafe\u{0301}").is_kept());
    }

    #[test]
    fn operation_methods_must_be_top_level_route_or_handler_definitions() {
        let rules = AnchorRules::empty();

        // Rust `.route(...)` closure body calling `post(event)` must not
        // anchor POST; the top-level `get(` still anchors GET.
        let closure =
            "let app = Router::new().route(\"/api/runs\", get(|| async { post(event); }));\n";
        let (_dir, reader) = repo_with_file("server.rs", closure);
        let span = cite("server.rs", 1, 1, closure.trim_end());
        let verify = |method: &str, path: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    span.clone(),
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };
        assert_eq!(
            verify("POST", "/api/runs")
                .drop_record()
                .map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
        assert!(verify("GET", "/api/runs").is_kept());

        // Python class block: a `post(event)` call in a handler body must not
        // anchor POST; `async def get(` anchors GET.
        let class_py = "\
class RunsView(HomeAssistantView):
    url = \"/api/runs\"

    async def get(self, request):
        post(event)
        return self.json({})
";
        let (_dir, reader) = repo_with_file("view.py", class_py);
        let span = cite("view.py", 1, 6, class_py.trim_end());
        let verify = |method: &str, path: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    span.clone(),
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };
        assert_eq!(
            verify("POST", "/api/runs")
                .drop_record()
                .map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
        assert!(verify("GET", "/api/runs").is_kept());

        // Python fallback block without class header, same body call.
        let fallback_py = "\
    url = \"/api/runs\"

    async def get(self, request):
        post(event)
        return self.json({})
";
        let (_dir, reader) = repo_with_file("view.py", fallback_py);
        let span = cite("view.py", 1, 5, fallback_py.trim_end());
        let verify = |method: &str, path: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    span.clone(),
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };
        assert_eq!(
            verify("POST", "/api/runs")
                .drop_record()
                .map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
        assert!(verify("GET", "/api/runs").is_kept());
    }

    #[test]
    fn python_single_quoted_strings_with_semicolons_or_quotes_are_masked() {
        let python = "\
msg = 'field; nope'
msg = 'x; requires_auth'
msg = '404; nope'
msg = 'StatusCode::NOT_FOUND; nope'
msg = 'field\"nope'
msg = 'requires_auth\"nope'
";
        let (_dir, reader) = repo_with_file("view.py", python);
        let rules = axum_rules();
        let verify = |line: u32, snippet: &str, kind: ElementKind, target: AnchorTarget| {
            reader.verify_element_citation(
                &request(
                    "route",
                    kind,
                    "/pointer",
                    cite("view.py", line, line, snippet),
                    target,
                ),
                &rules,
            )
        };
        for (line, snippet, kind, target) in [
            (
                1,
                "msg = 'field; nope'",
                ElementKind::RequestField,
                AnchorTarget::identifier("field"),
            ),
            (
                2,
                "msg = 'x; requires_auth'",
                ElementKind::Security,
                AnchorTarget::security(),
            ),
            (
                3,
                "msg = '404; nope'",
                ElementKind::StatusCode,
                AnchorTarget::status_code(404),
            ),
            (
                4,
                "msg = 'StatusCode::NOT_FOUND; nope'",
                ElementKind::StatusCode,
                AnchorTarget::status_code(404),
            ),
            (
                5,
                "msg = 'field\"nope'",
                ElementKind::RequestField,
                AnchorTarget::identifier("field"),
            ),
            (
                6,
                "msg = 'requires_auth\"nope'",
                ElementKind::Security,
                AnchorTarget::security(),
            ),
        ] {
            let result = verify(line, snippet, kind, target);
            assert_eq!(
                result.drop_record().map(|d| d.drop_reason),
                Some(DropReason::AnchorMismatch),
                "python string literal on line {line} must not anchor {kind:?}"
            );
        }
    }

    #[test]
    fn raw_string_route_paths_and_tuple_extra_urls_anchor() {
        let rules = AnchorRules::empty();

        // Rust raw-string route paths without `#` survive public comment
        // stripping: r"..." and br"...". Raw strings with `#` delimiters are
        // cut at `#` by the fail-closed T3.2 stripper and therefore fail closed.
        let server = "\
let app = Router::new()
    .route(r\"/api/runs\", get(get_runs))
    .route(br\"/api/health\", get(health))
    .route(r#\"/api/users/{id}\"#, get(get_user));
";
        let (_dir, reader) = repo_with_file("server.rs", server);
        let span = cite(
            "server.rs",
            2,
            4,
            "    .route(r\"/api/runs\", get(get_runs))\n    .route(br\"/api/health\", get(health))\n    .route(r#\"/api/users/{id}\"#, get(get_user));",
        );
        let verify = |method: &str, path: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    span.clone(),
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            )
        };
        assert!(verify("GET", "/api/runs").is_kept());
        assert!(verify("GET", "/api/health").is_kept());
        // r#"..."# fails closed because strip_comments cuts at `#`.
        assert_eq!(
            verify("GET", "/api/users/{id}")
                .drop_record()
                .map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
        assert_eq!(
            verify("GET", "/api/users")
                .drop_record()
                .map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
        assert_eq!(
            verify("POST", "/api/runs")
                .drop_record()
                .map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // Python tuple `extra_urls` with single-quoted entries.
        let python = "\
class RunsView(HomeAssistantView):
    url = \"/api/runs\"
    extra_urls = ('/api/runs/{id}', '/api/runs/{id}/config')

    async def get(self, request):
        return self.json({})
";
        let (_dir, reader) = repo_with_file("view.py", python);
        let span = cite("view.py", 1, 6, python.trim_end());
        for path in ["/api/runs", "/api/runs/{id}", "/api/runs/{id}/config"] {
            let result = reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/paths",
                    span.clone(),
                    AnchorTarget::operation("GET", path),
                ),
                &rules,
            );
            assert!(result.is_kept(), "path {path}: {result:?}");
        }
    }

    #[test]
    fn rust_raw_strings_are_masked_for_security_and_status() {
        let server = "\
let msg = r#\"requires_auth\"#;
let sym = r#\"StatusCode::NOT_FOUND\"#;
let ok = r#\"Json(\"#;
return (StatusCode::NOT_FOUND, Json(body));
";
        let (_dir, reader) = repo_with_file("server.rs", server);
        let rules = axum_rules();
        let verify = |line: u32, snippet: &str, kind: ElementKind, target: AnchorTarget| {
            reader.verify_element_citation(
                &request(
                    "route",
                    kind,
                    "/pointer",
                    cite("server.rs", line, line, snippet),
                    target,
                ),
                &rules,
            )
        };
        for (line, snippet, kind, target) in [
            (
                1,
                "let msg = r#\"requires_auth\"#;",
                ElementKind::Security,
                AnchorTarget::security(),
            ),
            (
                2,
                "let sym = r#\"StatusCode::NOT_FOUND\"#;",
                ElementKind::StatusCode,
                AnchorTarget::status_code(404),
            ),
            (
                3,
                "let ok = r#\"Json(\"#;",
                ElementKind::StatusCode,
                AnchorTarget::status_code(200),
            ),
        ] {
            let result = verify(line, snippet, kind, target);
            assert_eq!(
                result.drop_record().map(|d| d.drop_reason),
                Some(DropReason::AnchorMismatch),
                "raw string on line {line} must not anchor {kind:?}"
            );
        }
        // Real code on line 4 still anchors both status and implicit marker.
        assert!(
            verify(
                4,
                "return (StatusCode::NOT_FOUND, Json(body));",
                ElementKind::StatusCode,
                AnchorTarget::status_code(404),
            )
            .is_kept()
        );
    }

    #[test]
    fn comments_after_quoted_raw_like_strings_and_multiline_raw_strings_do_not_anchor() {
        let rules = axum_rules();

        // Comment text after ordinary quoted strings that contain raw-string
        // lookalikes must never reach anchor checks.
        let server = "\
let mode = \"bar\"; // secret_field \"x\"
let mode2 = \"foo r\"; // secret_field \"
let mode3 = \"foo r#\"; // secret_field \"#
";
        let (_dir, reader) = repo_with_file("server.rs", server);
        for (line, snippet) in [
            (1, "let mode = \"bar\"; // secret_field \"x\""),
            (2, "let mode2 = \"foo r\"; // secret_field \""),
            (3, "let mode3 = \"foo r#\"; // secret_field \"#"),
        ] {
            let result = reader.verify_element_citation(
                &request(
                    "schema",
                    ElementKind::RequestField,
                    "/properties/secret_field",
                    cite("server.rs", line, line, snippet),
                    AnchorTarget::identifier("secret_field"),
                ),
                &rules,
            );
            assert_eq!(
                result.drop_record().map(|d| d.drop_reason),
                Some(DropReason::AnchorMismatch),
                "comment after string on line {line} must not anchor"
            );
        }

        // Lines inside a multiline raw string are masked on top of the
        // fail-closed stripped text, so fields/security/status inside cannot
        // anchor.
        let multiline = "\
let s = r#\"line1
field_x
requires_auth
404
\"#;
";
        let (_dir, reader) = repo_with_file("server.rs", multiline);
        let span = cite("server.rs", 1, 5, multiline.trim_end());
        let verify = |kind: ElementKind, target: AnchorTarget| {
            reader.verify_element_citation(
                &request("schema", kind, "/pointer", span.clone(), target),
                &rules,
            )
        };
        for (kind, target) in [
            (
                ElementKind::RequestField,
                AnchorTarget::identifier("field_x"),
            ),
            (ElementKind::Security, AnchorTarget::security()),
            (ElementKind::StatusCode, AnchorTarget::status_code(404)),
        ] {
            let result = verify(kind, target);
            assert_eq!(
                result.drop_record().map(|d| d.drop_reason),
                Some(DropReason::AnchorMismatch),
                "multiline raw string content must not anchor {kind:?}"
            );
        }

        // Unterminated multiline raw string blanks the remainder of the span.
        let unclosed = "\
let s = r#\"line1
field_x
";
        let (_dir, reader) = repo_with_file("server.rs", unclosed);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field_x",
                cite("server.rs", 1, 2, unclosed.trim_end()),
                AnchorTarget::identifier("field_x"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn continuation_line_citations_inside_multiline_strings_are_masked() {
        let rules = axum_rules();

        // Citing only line 2 inside an r#"..."# multiline raw string.
        let raw_hash = "let s = r#\"line1\nfield_x\n\"#;\n";
        let (_dir, reader) = repo_with_file("server.rs", raw_hash);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field_x",
                cite("server.rs", 2, 2, "field_x"),
                AnchorTarget::identifier("field_x"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // Citing only line 2 inside an r"..." multiline raw string.
        let raw_plain = "let s = r\"line1\nfield_x\n\";\n";
        let (_dir, reader) = repo_with_file("server.rs", raw_plain);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field_x",
                cite("server.rs", 2, 2, "field_x"),
                AnchorTarget::identifier("field_x"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // Security and status continuation lines inside a multiline raw string.
        let multiline = "let s = r#\"line1\nrequires_auth\n404\n\"#;\n";
        let (_dir, reader) = repo_with_file("server.rs", multiline);
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Security,
                "/security",
                cite("server.rs", 2, 2, "requires_auth"),
                AnchorTarget::security(),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::StatusCode,
                "/responses/404",
                cite("server.rs", 3, 3, "404"),
                AnchorTarget::status_code(404),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // Nested-hash raw strings are masked too.
        let nested = "let s = r##\"line1\nfield_x\n\"##;\n";
        let (_dir, reader) = repo_with_file("server.rs", nested);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field_x",
                cite("server.rs", 2, 2, "field_x"),
                AnchorTarget::identifier("field_x"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn raw_opener_after_string_with_raw_lookalike_is_detected() {
        let rules = AnchorRules::empty();
        let server = "let a = \"foo r\"; let b = r#\"line1\nfield_x\n\"#;\n";
        let (_dir, reader) = repo_with_file("server.rs", server);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field_x",
                cite("server.rs", 1, 3, server.trim_end()),
                AnchorTarget::identifier("field_x"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // A char literal containing a quote must also be skipped rather than
        // opening a false string state before the real raw opener.
        let char_lit = "let a = '\"'; let b = r#\"line1\nfield_x\n\"#;\n";
        let (_dir, reader) = repo_with_file("server.rs", char_lit);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field_x",
                cite("server.rs", 1, 3, char_lit.trim_end()),
                AnchorTarget::identifier("field_x"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn python_multiline_string_continuation_lines_are_masked() {
        let rules = axum_rules();

        // Triple-double-quoted docstring: citing only a continuation line.
        let doc = "DOC = \"\"\"\nfield_x\n\"\"\"\n";
        let (_dir, reader) = repo_with_file("view.py", doc);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field_x",
                cite("view.py", 2, 2, "field_x"),
                AnchorTarget::identifier("field_x"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // Triple-single-quoted docstring.
        let triple_single = "DOC = '''\nfield_x\n'''\n";
        let (_dir, reader) = repo_with_file("view.py", triple_single);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field_x",
                cite("view.py", 2, 2, "field_x"),
                AnchorTarget::identifier("field_x"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // Security and status text on triple-string continuation lines.
        let sensitive = "DOC = \"\"\"\nrequires_auth\n404\n\"\"\"\n";
        let (_dir, reader) = repo_with_file("view.py", sensitive);
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Security,
                "/security",
                cite("view.py", 2, 2, "requires_auth"),
                AnchorTarget::security(),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::StatusCode,
                "/responses/404",
                cite("view.py", 3, 3, "404"),
                AnchorTarget::status_code(404),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // Backslash-continued single-quoted string: citing line 2 only.
        let continued = "msg = 'line1 \\\nfield_x'\n";
        let (_dir, reader) = repo_with_file("view.py", continued);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field_x",
                cite("view.py", 2, 2, "field_x'"),
                AnchorTarget::identifier("field_x"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // Function docstring: citing only line 3.
        let function_doc = "def f():\n    \"\"\"docs\n    field_y\n    \"\"\"\n";
        let (_dir, reader) = repo_with_file("view.py", function_doc);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field_y",
                cite("view.py", 3, 3, "    field_y"),
                AnchorTarget::identifier("field_y"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // Same-line Python strings and same-line triple strings remain masked.
        let single_line = "\
msg = 'field_x'
auth = \"requires_auth\"
triple = \"\"\"field_y\"\"\"
";
        let (_dir, reader) = repo_with_file("view.py", single_line);
        for (line, snippet, kind, target) in [
            (
                1,
                "msg = 'field_x'",
                ElementKind::RequestField,
                AnchorTarget::identifier("field_x"),
            ),
            (
                2,
                "auth = \"requires_auth\"",
                ElementKind::Security,
                AnchorTarget::security(),
            ),
            (
                3,
                "triple = \"\"\"field_y\"\"\"",
                ElementKind::RequestField,
                AnchorTarget::identifier("field_y"),
            ),
        ] {
            let result = reader.verify_element_citation(
                &request(
                    "schema",
                    kind,
                    "/pointer",
                    cite("view.py", line, line, snippet),
                    target,
                ),
                &rules,
            );
            assert_eq!(
                result.drop_record().map(|d| d.drop_reason),
                Some(DropReason::AnchorMismatch),
                "single-line python string on line {line} must not anchor"
            );
        }
    }

    #[test]
    fn python_same_line_triple_quoted_strings_with_internal_quotes_are_masked() {
        let rules = axum_rules();
        let verify =
            |file: &str, line: u32, snippet: &str, kind: ElementKind, target: AnchorTarget| {
                let (_dir, reader) = repo_with_file("view.py", file);
                reader.verify_element_citation(
                    &request(
                        "schema",
                        kind,
                        "/pointer",
                        cite("view.py", line, line, snippet),
                        target,
                    ),
                    &rules,
                )
            };

        for (line_text, kind, target) in [
            (
                "DOC = \"\"\"hello \" field_x \"\"\"\n",
                ElementKind::RequestField,
                AnchorTarget::identifier("field_x"),
            ),
            (
                "DOC = \"\"\"hello \" requires_auth \"\"\"\n",
                ElementKind::Security,
                AnchorTarget::security(),
            ),
            (
                "DOC = \"\"\"hello \" 404 \"\"\"\n",
                ElementKind::StatusCode,
                AnchorTarget::status_code(404),
            ),
            (
                "DOC = '''hello ' field_x '''\n",
                ElementKind::RequestField,
                AnchorTarget::identifier("field_x"),
            ),
            (
                "DOC = f\"\"\"hello \" field_x \"\"\"\n",
                ElementKind::RequestField,
                AnchorTarget::identifier("field_x"),
            ),
            (
                "DOC = r\"\"\"hello \" field_x \"\"\"\n",
                ElementKind::RequestField,
                AnchorTarget::identifier("field_x"),
            ),
            (
                "DOC = b\"\"\"hello \" field_x \"\"\"\n",
                ElementKind::RequestField,
                AnchorTarget::identifier("field_x"),
            ),
            (
                "DOC = rb\"\"\"hello \" field_x \"\"\"\n",
                ElementKind::RequestField,
                AnchorTarget::identifier("field_x"),
            ),
            (
                "DOC = fr\"\"\"hello \" field_x \"\"\"\n",
                ElementKind::RequestField,
                AnchorTarget::identifier("field_x"),
            ),
        ] {
            let snippet = line_text.trim_end();
            let result = verify(line_text, 1, snippet, kind, target);
            assert_eq!(
                result.drop_record().map(|d| d.drop_reason),
                Some(DropReason::AnchorMismatch),
                "same-line triple string {line_text:?} must not anchor {kind:?}"
            );
        }

        // Multiline triple strings remain masked.
        let multiline = "DOC = \"\"\"\nfield_x\n\"\"\"\n";
        let result = verify(
            multiline,
            2,
            "field_x",
            ElementKind::RequestField,
            AnchorTarget::identifier("field_x"),
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn python_fstring_nested_quotes_are_masked() {
        let rules = axum_rules();
        let file = "x = f\"{d[\"field_x\"]}\"\n";
        let (_dir, reader) = repo_with_file("view.py", file);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field_x",
                cite("view.py", 1, 1, file.trim_end()),
                AnchorTarget::identifier("field_x"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // Nested quotes carrying security/status text are masked too.
        let sensitive = "\
auth = f\"{d[\"requires_auth\"]}\"
status = f\"{d[\"404\"]}\"
";
        let (_dir, reader) = repo_with_file("view.py", sensitive);
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Security,
                "/security",
                cite("view.py", 1, 1, "auth = f\"{d[\"requires_auth\"]}\""),
                AnchorTarget::security(),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::StatusCode,
                "/responses/404",
                cite("view.py", 2, 2, "status = f\"{d[\"404\"]}\""),
                AnchorTarget::status_code(404),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn python_triple_fstring_with_nested_same_quote_triple_string_is_masked() {
        let rules = axum_rules();

        // Triple-double-quoted f-string with a nested same-quote triple string.
        let double = "x = f\"\"\"{d[\"\"\"field_x\"\"\"]}\"\"\"\n";
        let (_dir, reader) = repo_with_file("view.py", double);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field_x",
                cite("view.py", 1, 1, double.trim_end()),
                AnchorTarget::identifier("field_x"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // Triple-single-quoted f-string variant.
        let single = "x = f'''{d['''field_x''']}'''\n";
        let (_dir, reader) = repo_with_file("view.py", single);
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/field_x",
                cite("view.py", 1, 1, single.trim_end()),
                AnchorTarget::identifier("field_x"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );

        // Security text inside the nested triple string is masked too.
        let auth = "x = f\"\"\"{d[\"\"\"requires_auth\"\"\"]}\"\"\"\n";
        let (_dir, reader) = repo_with_file("view.py", auth);
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Security,
                "/security",
                cite("view.py", 1, 1, auth.trim_end()),
                AnchorTarget::security(),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn verify_dependency_unchanged_relocated_and_stale() {
        use crate::core::dependency::{Dependency, DependencyKind};

        let source = "fn helper() {\n    let x = 1;\n}\n\nfn handler() {\n    helper();\n}\n";
        let (dir, reader) = repo_with_file("src/lib.rs", source);
        let dependency = Dependency {
            file: "src/lib.rs".to_owned(),
            start_line: Some(1),
            end_line: Some(3),
            kind: DependencyKind::Helper,
            name: Some("helper".to_owned()),
            snippet: Some("fn helper() {\n    let x = 1;\n}".to_owned()),
        };
        assert_eq!(
            reader.verify_dependency(&dependency),
            DependencyOutcome::Unchanged
        );

        // Moving the declaration down relocates instead of going stale.
        fs::write(
            dir.path().join("src/lib.rs"),
            format!("// inserted\n// inserted\n{source}"),
        )
        .expect("rewrite fixture");
        reader.clear_cache();
        let relocated = reader.verify_dependency(&dependency);
        let DependencyOutcome::Relocated(moved) = relocated else {
            panic!("expected relocation, got {relocated:?}");
        };
        assert_eq!(moved.span(), Some((3, 5)));
        assert_eq!(moved.snippet, dependency.snippet);
        assert_eq!(moved.kind, DependencyKind::Helper);

        // Changing the declaration content is stale, not a relocation.
        fs::write(
            dir.path().join("src/lib.rs"),
            "fn helper() {\n    let x = 2;\n}\n",
        )
        .expect("rewrite fixture");
        reader.clear_cache();
        assert!(matches!(
            reader.verify_dependency(&dependency),
            DependencyOutcome::Stale {
                reason: DependencyStaleReason::ContentMismatch,
                ..
            }
        ));

        // A duplicated snippet is ambiguous and fails closed: the recorded
        // span no longer matches, and two other positions do.
        fs::write(
            dir.path().join("src/lib.rs"),
            format!("// shifted\n{source}{source}"),
        )
        .expect("rewrite fixture");
        reader.clear_cache();
        assert!(matches!(
            reader.verify_dependency(&dependency),
            DependencyOutcome::Stale {
                reason: DependencyStaleReason::ContentMismatch,
                ..
            }
        ));

        // A missing file is reported as file-missing.
        fs::remove_file(dir.path().join("src/lib.rs")).expect("remove fixture");
        reader.clear_cache();
        assert!(matches!(
            reader.verify_dependency(&dependency),
            DependencyOutcome::Stale {
                reason: DependencyStaleReason::FileMissing,
                ..
            }
        ));
    }

    #[test]
    fn verify_dependency_file_only_and_invalid_ranges() {
        use crate::core::dependency::{Dependency, DependencyKind};

        let (_dir, reader) = repo_with_file("src/router.rs", "Router::new()\n");
        let file_only = Dependency::file_only(
            "src/router.rs",
            DependencyKind::Module,
            Some("router".to_owned()),
        );
        assert_eq!(
            reader.verify_dependency(&file_only),
            DependencyOutcome::Unchanged
        );

        let mut invalid = file_only.clone();
        invalid.start_line = Some(4);
        invalid.end_line = Some(2);
        assert!(matches!(
            reader.verify_dependency(&invalid),
            DependencyOutcome::Stale {
                reason: DependencyStaleReason::RangeInvalid,
                ..
            }
        ));

        // A span beyond the file is range-invalid when no snippet is recorded.
        let mut beyond = file_only.clone();
        beyond.start_line = Some(9);
        beyond.end_line = Some(9);
        assert!(matches!(
            reader.verify_dependency(&beyond),
            DependencyOutcome::Stale {
                reason: DependencyStaleReason::RangeInvalid,
                ..
            }
        ));

        // An end_line beyond EOF is range-invalid even when the stored snippet
        // still matches the in-file prefix (review L3).
        let mut overrun = Dependency {
            file: "src/router.rs".to_owned(),
            start_line: Some(1),
            end_line: Some(4),
            kind: DependencyKind::Module,
            name: None,
            snippet: Some("Router::new()".to_owned()),
        };
        assert!(matches!(
            reader.verify_dependency(&overrun),
            DependencyOutcome::Stale {
                reason: DependencyStaleReason::RangeInvalid,
                ..
            }
        ));
        overrun.snippet = None;
        assert!(matches!(
            reader.verify_dependency(&overrun),
            DependencyOutcome::Stale {
                reason: DependencyStaleReason::RangeInvalid,
                ..
            }
        ));
    }

    #[test]
    fn citation_reader_caches_normalized_lines_per_cited_path() {
        let (_dir, reader) = repo_with_file("main.rs", "fn handler() {\n    let x = 1;\n}\n");
        let citation = Citation {
            file: "main.rs".to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: "fn handler() {".to_owned(),
        };
        assert!(reader.verify_citation(&citation, &|_| true).passed());
        assert_eq!(reader.cache.lock().expect("cache lock").len(), 1);
        assert!(reader.verify_citation(&citation, &|_| true).passed());
        assert_eq!(reader.cache.lock().expect("cache lock").len(), 1);
        let _ = reader.relocate_citation(&citation);
        let _ = reader.source_span_text(&citation);
        assert_eq!(
            reader.cache.lock().expect("cache lock").len(),
            1,
            "relocate/source_span must reuse the cached file"
        );
        let missing = Citation {
            file: "missing.rs".to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: "x".to_owned(),
        };
        assert!(!reader.verify_citation(&missing, &|_| true).passed());
        assert_eq!(
            reader.cache.lock().expect("cache lock").len(),
            1,
            "missing files must not add cache entries"
        );
    }

    #[test]
    fn citation_reader_cache_snapshot_invalidate_and_clear() {
        let (dir, reader) = repo_with_file("main.rs", "fn handler() {\n    let x = 1;\n}\n");
        let old = Citation {
            file: "main.rs".to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: "fn handler() {".to_owned(),
        };
        let new = Citation {
            file: "main.rs".to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: "fn changed() {".to_owned(),
        };
        assert!(reader.verify_citation(&old, &|_| true).passed());
        fs::write(
            dir.path().join("main.rs"),
            "fn changed() {\n    let x = 2;\n}\n",
        )
        .expect("rewrite fixture");

        // Cached snapshot semantics: the existing reader keeps the old bytes
        // until explicitly invalidated, and the miss is not cached.
        assert!(reader.verify_citation(&old, &|_| true).passed());
        assert!(!reader.verify_citation(&new, &|_| true).passed());
        assert_eq!(reader.cache.lock().expect("cache lock").len(), 1);

        reader.invalidate("main.rs");
        assert!(reader.cache.lock().expect("cache lock").is_empty());
        assert!(!reader.verify_citation(&old, &|_| true).passed());
        assert!(reader.verify_citation(&new, &|_| true).passed());

        // clear_cache also drops entries; a cloned reader keeps its own copy
        // of the cache until invalidated independently.
        let clone = reader.clone();
        fs::write(dir.path().join("main.rs"), "fn third() {\n}\n").expect("rewrite fixture");
        assert!(reader.verify_citation(&new, &|_| true).passed());
        assert!(clone.verify_citation(&new, &|_| true).passed());
        assert!(clone.verify_citation(&new, &|_| true).passed());
        reader.clear_cache();
        assert!(reader.cache.lock().expect("cache lock").is_empty());
        assert!(!reader.verify_citation(&new, &|_| true).passed());
        // The clone still has its independent snapshot.
        assert!(clone.verify_citation(&new, &|_| true).passed());
        clone.clear_cache();
        assert!(!clone.verify_citation(&new, &|_| true).passed());
    }

    #[test]
    fn citation_reader_caches_python_const_maps_across_fallbacks() {
        let dir = tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join("pkg")).expect("create package");
        fs::write(dir.path().join("pkg/__init__.py"), "").expect("write init");
        fs::write(
            dir.path().join("pkg/consts.py"),
            "API_PATH = \"/api/things\"\n",
        )
        .expect("write consts");
        let source = "from homeassistant.components.http import HomeAssistantView\nfrom .consts import API_PATH\n\n\nclass ThingsView(HomeAssistantView):\n    url = API_PATH\n\n    async def get(self, request):\n        return None\n\n    async def post(self, request):\n        return None\n";
        fs::write(dir.path().join("pkg/views.py"), source).expect("write views");
        let lines: Vec<&str> = source.lines().collect();
        let post_line = lines
            .iter()
            .position(|line| line.contains("async def post"))
            .expect("post handler") as u32
            + 1;
        let reader = CitationReader::new(dir.path()).expect("reader");
        let rules = AnchorRules::empty();
        let citation = cite(
            "pkg/views.py",
            post_line,
            post_line,
            "    async def post(self, request):",
        );
        let request = ElementRequest::new(
            "POST /api/things",
            ElementKind::Operation,
            "/paths",
            SourceKind::LlmDraft,
            citation.clone(),
            AnchorTarget::operation("POST", "/api/things"),
        );
        // Handler-only citations for a multi-method view rely on the
        // full-file Python const fallback; repeated checks over the same
        // cited file must reuse one cached const map.
        for _ in 0..5 {
            assert!(
                reader.verify_element_citation(&request, &rules).is_kept(),
                "post handler fallback must pass"
            );
        }
        assert_eq!(
            reader.python_const_resolution_count(),
            1,
            "const map must be resolved once per cited path"
        );
        // Invalidation drops the cached map and forces one fresh resolution.
        reader.invalidate("pkg/views.py");
        assert!(reader.verify_element_citation(&request, &rules).is_kept());
        assert_eq!(reader.python_const_resolution_count(), 2);
        // Portable verification shares the cached map.
        reader.clear_cache();
        let portable = reader.verify_operation_citation_without_snippet(
            &citation,
            "POST",
            "/api/things",
            Some(&|text: &str, language: AnchorLanguage| {
                operation_anchor_matches_template(text, "POST", "/api/things", language)
            }),
        );
        assert!(portable.passed(), "{portable:?}");
        assert!(reader.verify_element_citation(&request, &rules).is_kept());
        assert_eq!(reader.python_const_resolution_count(), 3);
    }

    #[test]
    fn python_const_resolver_applies_top_level_events_in_source_order() {
        // An assignment before a later import loses to the import (Python's
        // last binding wins).
        let dir = tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join("pkg")).expect("create package");
        fs::write(dir.path().join("pkg/__init__.py"), "").expect("write init");
        fs::write(
            dir.path().join("pkg/consts.py"),
            "API_PATH = \"/api/from-import\"\n",
        )
        .expect("write consts");
        let source = "API_PATH = \"/api/local\"\nfrom .consts import API_PATH\nurl = API_PATH\n";
        let cited_rel = "pkg/views.py";
        fs::write(dir.path().join(cited_rel), source).expect("write views");
        let consts = resolve_python_consts_for_repo(dir.path(), cited_rel, source);
        assert_eq!(
            consts.get("url").map(String::as_str),
            Some("/api/from-import")
        );

        // An import before a later assignment loses to the assignment.
        let source = "from .consts import API_PATH\nAPI_PATH = \"/api/override\"\nurl = API_PATH\n";
        fs::write(dir.path().join(cited_rel), source).expect("rewrite views");
        let consts = resolve_python_consts_for_repo(dir.path(), cited_rel, source);
        assert_eq!(consts.get("url").map(String::as_str), Some("/api/override"));

        // Module import without alias binds the full dotted prefix.
        let module_source = "import pkg.consts\nurl = pkg.consts.API_PATH\n";
        fs::write(dir.path().join(cited_rel), module_source).expect("rewrite views");
        let consts = resolve_python_consts_for_repo(dir.path(), cited_rel, module_source);
        assert_eq!(
            consts.get("url").map(String::as_str),
            Some("/api/from-import")
        );
    }

    // ------------------------------------------------------------------
    // JavaScript / TypeScript anchor language
    // ------------------------------------------------------------------

    #[test]
    fn javascript_comment_stripping_is_string_regex_and_block_aware() {
        let js = "// line comment\nconst a = 'https://example.com/x'; // tail\nconst b = `a // b`;\nconst r = /\\/\\//;\n/* block\n   secret_field\n*/\nconst c = 1;\n";
        let stripped = strip_comments_in(js, AnchorLanguage::JavaScript);
        let lines: Vec<&str> = stripped.lines().collect();
        assert_eq!(lines.len(), 8);
        assert_eq!(lines[0], "");
        assert_eq!(lines[1], "const a = 'https://example.com/x';");
        assert_eq!(lines[2], "const b = `a // b`;");
        assert_eq!(lines[3], "const r = /\\/\\//;");
        assert_eq!(lines[4], "");
        assert_eq!(lines[5], "");
        assert_eq!(lines[6], "");
        assert_eq!(lines[7], "const c = 1;");
    }

    #[test]
    fn javascript_operation_anchor_matches_express_declarations() {
        let source = "\
const app = express();
app.get('/health', health);
router.post(\"/users/:id\", mw, updateUser);
app.route('/books')
  .get(listBooks)
  .post(createBook);
";
        assert!(operation_anchor_matches_in(
            "app.get('/health', health)",
            "GET",
            "/health",
            AnchorLanguage::JavaScript
        ));
        assert!(operation_anchor_matches_in(
            "router.post(\"/users/:id\", mw, updateUser)",
            "post",
            "/users/:id",
            AnchorLanguage::JavaScript
        ));
        for method in ["GET", "POST"] {
            assert!(operation_anchor_matches_in(
                "app.route('/books')\n  .get(listBooks)\n  .post(createBook);",
                method,
                "/books",
                AnchorLanguage::JavaScript
            ));
        }
        // Path from one declaration cannot combine with a method from another.
        assert!(!operation_anchor_matches_in(
            "app.get('/a', h); app.post('/b', h);",
            "POST",
            "/a",
            AnchorLanguage::JavaScript
        ));
        assert!(!operation_anchor_matches_in(
            "app.get('/health', health)",
            "POST",
            "/health",
            AnchorLanguage::JavaScript
        ));
        assert!(!operation_anchor_matches_in(
            "app.get('/health', health)",
            "GET",
            "/healthz",
            AnchorLanguage::JavaScript
        ));
        // Mounted router local declarations anchor the prefixed path on a
        // segment boundary only.
        assert!(operation_anchor_matches_in(
            "router.get('/items', list);",
            "GET",
            "/api/v1/items",
            AnchorLanguage::JavaScript
        ));
        assert!(!operation_anchor_matches_in(
            "router.get('/items', list);",
            "GET",
            "/api/v1/items-extra",
            AnchorLanguage::JavaScript
        ));
        assert!(operation_anchor_matches_in(
            "router.get('/', root);",
            "GET",
            "/api/",
            AnchorLanguage::JavaScript
        ));
        assert!(!operation_anchor_matches_in(
            "router.get('/', root);",
            "GET",
            "/api/items",
            AnchorLanguage::JavaScript
        ));
        // A nested client.get inside a handler call is not another route.
        assert!(!operation_anchor_matches_in(
            "app.get('/outer', () => { client.get('/inner', h); });",
            "GET",
            "/inner",
            AnchorLanguage::JavaScript
        ));
        let _ = source;
    }

    #[test]
    fn javascript_anchor_rules_ignore_strings_comments_regex_and_templates() {
        let source = "\
const app = express();
// app.get('/commented', h);
/* app.post('/blocked', h); */
const fake = \"app.put('/string', h)\";
const tpl = `app.delete('/tpl', h)`;
const re = /app\\.get\\('\\/regex', h\\)/;
app.get('/real', (req, res) => {
  const name = 'field_x';
  const other = \"name\";
  // name: string
  const re2 = /name:/;
  const t = `name: string`;
  if (req.missing) res.status(404).json({ error: 'not found 500' });
  res.status(201).json({ name });
});
";
        let (_dir, reader) = repo_with_file("server.js", source);
        let rules = AnchorRules::empty();
        let verify = |line: u32, snippet: &str, kind, target| {
            reader.verify_element_citation(
                &request(
                    "route",
                    kind,
                    "/p",
                    cite("server.js", line, line, snippet),
                    target,
                ),
                &rules,
            )
        };
        // Real route anchors.
        assert!(
            verify(
                7,
                "app.get('/real', (req, res) => {",
                ElementKind::Operation,
                AnchorTarget::operation("GET", "/real")
            )
            .is_kept()
        );
        // Fake route declarations in comments/strings/templates/regex drop.
        for (line, snippet, method, path) in [
            (2, "// app.get('/commented', h);", "GET", "/commented"),
            (3, "/* app.post('/blocked', h); */", "POST", "/blocked"),
            (
                4,
                "const fake = \"app.put('/string', h)\";",
                "PUT",
                "/string",
            ),
            (5, "const tpl = `app.delete('/tpl', h)`;", "DELETE", "/tpl"),
            (
                6,
                "const re = /app\\.get\\('\\/regex', h\\)/;",
                "GET",
                "/regex",
            ),
        ] {
            let result = verify(
                line,
                snippet,
                ElementKind::Operation,
                AnchorTarget::operation(method, path),
            );
            assert!(
                !result.is_kept(),
                "fake declaration must drop: line {line}, method {method}, path {path}: {result:?}"
            );
        }
        // Identifier anchors use word boundaries outside strings/comments.
        assert!(
            verify(
                8,
                "  const name = 'field_x';",
                ElementKind::RequestField,
                AnchorTarget::identifier("name")
            )
            .is_kept()
        );
        for (line, snippet) in [
            (9, "  const other = \"name\";"),
            (10, "  // name: string"),
            (11, "  const re2 = /name:/;"),
            (12, "  const t = `name: string`;"),
        ] {
            let result = verify(
                line,
                snippet,
                ElementKind::RequestField,
                AnchorTarget::identifier("name"),
            );
            assert!(!result.is_kept(), "line {line} must not anchor: {result:?}");
        }
        // Status numeric literals outside strings/comments anchor.
        assert!(
            verify(
                13,
                "  if (req.missing) res.status(404).json({ error: 'not found 500' });",
                ElementKind::StatusCode,
                AnchorTarget::status_code(404)
            )
            .is_kept()
        );
        assert!(
            !verify(
                13,
                "  if (req.missing) res.status(404).json({ error: 'not found 500' });",
                ElementKind::StatusCode,
                AnchorTarget::status_code(500)
            )
            .is_kept()
        );
        assert!(
            verify(
                14,
                "  res.status(201).json({ name });",
                ElementKind::StatusCode,
                AnchorTarget::status_code(201)
            )
            .is_kept()
        );
        // Security token presence ignores strings/comments.
        assert!(
            !verify(
                1,
                "const app = express();",
                ElementKind::Security,
                AnchorTarget::security()
            )
            .is_kept()
        );
        let auth_source = "\
app.use(authMiddleware);
const s = 'authMiddleware';
// requireAuth
app.use('/admin', requireAuth);
";
        let (_dir, auth_reader) = repo_with_file("auth.ts", auth_source);
        let verify_auth = |line: u32, snippet: &str| {
            auth_reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::Security,
                    "/security",
                    cite("auth.ts", line, line, snippet),
                    AnchorTarget::security(),
                ),
                &rules,
            )
        };
        assert!(verify_auth(1, "app.use(authMiddleware);").is_kept());
        assert!(!verify_auth(2, "const s = 'authMiddleware';").is_kept());
        assert!(!verify_auth(3, "// requireAuth").is_kept());
        assert!(verify_auth(4, "app.use('/admin', requireAuth);").is_kept());
    }

    #[test]
    fn javascript_multiline_template_and_block_comment_lines_are_masked() {
        let source = "\
const app = express();
const t = `line1
field_x
404
requires_auth
line5`;
/*
block_field
*/
";
        let (_dir, reader) = repo_with_file("server.js", source);
        let rules = AnchorRules::empty();
        for (line, snippet, kind, target) in [
            (
                3,
                "field_x",
                ElementKind::RequestField,
                AnchorTarget::identifier("field_x"),
            ),
            (
                4,
                "404",
                ElementKind::StatusCode,
                AnchorTarget::status_code(404),
            ),
            (
                5,
                "requires_auth",
                ElementKind::Security,
                AnchorTarget::security(),
            ),
            (
                8,
                "block_field",
                ElementKind::RequestField,
                AnchorTarget::identifier("block_field"),
            ),
        ] {
            let result = reader.verify_element_citation(
                &request(
                    "route",
                    kind,
                    "/p",
                    cite("server.js", line, line, snippet),
                    target.clone(),
                ),
                &rules,
            );
            assert!(
                !result.is_kept(),
                "multiline string/comment line {line} must be masked: {result:?}"
            );
            let _ = target;
        }
        // Citing the full template opener line still lets a route-ish call
        // on another line anchor normally.
        let normal = "\
app.get('/ok', handler);
";
        let (_dir, normal_reader) = repo_with_file("ok.ts", normal);
        assert!(
            normal_reader
                .verify_element_citation(
                    &request(
                        "route",
                        ElementKind::Operation,
                        "/p",
                        cite("ok.ts", 1, 1, "app.get('/ok', handler);"),
                        AnchorTarget::operation("GET", "/ok"),
                    ),
                    &rules,
                )
                .is_kept()
        );
    }

    #[test]
    fn javascript_regex_division_and_statement_contexts_do_not_leak_anchors() {
        let source = "\
if (x) /secretField/.test(y);
if (x) /requireAuth/.test(y);
if (x) {} /404/.test(y);
const a = a++ / b; // secretField
const b = a + b; // 404 requireAuth
const c = {}; /afterBlock/.test(c);
return /returnedRegex/.test(c);
const d = a / b;
const secretField = 1;
";
        let (_dir, reader) = repo_with_file("state.js", source);
        let rules = AnchorRules::empty();
        let verify = |line: u32, snippet: &str, kind, target| {
            reader.verify_element_citation(
                &request(
                    "route",
                    kind,
                    "/p",
                    cite("state.js", line, line, snippet),
                    target,
                ),
                &rules,
            )
        };
        assert!(
            !verify(
                1,
                "if (x) /secretField/.test(y);",
                ElementKind::RequestField,
                AnchorTarget::identifier("secretField"),
            )
            .is_kept()
        );
        assert!(
            !verify(
                2,
                "if (x) /requireAuth/.test(y);",
                ElementKind::Security,
                AnchorTarget::security(),
            )
            .is_kept()
        );
        assert!(
            !verify(
                3,
                "if (x) {} /404/.test(y);",
                ElementKind::StatusCode,
                AnchorTarget::status_code(404),
            )
            .is_kept()
        );
        assert!(
            !verify(
                4,
                "const a = a++ / b; // secretField",
                ElementKind::RequestField,
                AnchorTarget::identifier("secretField"),
            )
            .is_kept()
        );
        assert!(
            !verify(
                5,
                "const b = a + b; // 404 requireAuth",
                ElementKind::StatusCode,
                AnchorTarget::status_code(404),
            )
            .is_kept()
        );
        assert!(
            !verify(
                5,
                "const b = a + b; // 404 requireAuth",
                ElementKind::Security,
                AnchorTarget::security(),
            )
            .is_kept()
        );
        assert!(
            !verify(
                6,
                "const c = {}; /afterBlock/.test(c);",
                ElementKind::RequestField,
                AnchorTarget::identifier("afterBlock"),
            )
            .is_kept()
        );
        assert!(
            !verify(
                7,
                "return /returnedRegex/.test(c);",
                ElementKind::RequestField,
                AnchorTarget::identifier("returnedRegex"),
            )
            .is_kept()
        );
        // A real declaration still anchors after the fixes.
        assert!(
            verify(
                9,
                "const secretField = 1;",
                ElementKind::RequestField,
                AnchorTarget::identifier("secretField"),
            )
            .is_kept()
        );
        assert!(
            !strip_comments_in(
                "const x = a++ / b; // secretField",
                AnchorLanguage::JavaScript
            )
            .contains("secretField")
        );
        assert!(
            !strip_comments_in(
                "const x = {} / b; // secretField",
                AnchorLanguage::JavaScript
            )
            .contains("secretField")
        );
    }

    // Issue #94: a `/` that begins a regex literal must be masked even when the
    // preceding construct is a spread, a label/`case` colon, an arrow block
    // body, or a `break`/`continue`/`debugger` statement (ASI).
    #[test]
    fn javascript_regex_after_spread_label_arrow_block_and_statement_keywords_is_masked() {
        let source = "\
const spread = [.../secretField/];
label: {} /secretField/.test(y);
switch (x) { case 1: {} /secretField/.test(y); }
const f = () => {}
/secretField/.test(y);
while (x) { break
/secretField/.test(y); }
while (y) { continue
/secretField/.test(y); }
debugger
/secretField/.test(y);
while (z) { break outer
/secretField/.test(y); }
const secretField = 1;
";
        let (_dir, reader) = repo_with_file("issue94.js", source);
        let rules = AnchorRules::empty();
        let verify = |start: u32, end: u32, snippet: &str| {
            reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::RequestField,
                    "/p",
                    cite("issue94.js", start, end, snippet),
                    AnchorTarget::identifier("secretField"),
                ),
                &rules,
            )
        };
        for (start, end, snippet) in [
            (1, 1, "const spread = [.../secretField/];"),
            (2, 2, "label: {} /secretField/.test(y);"),
            (3, 3, "switch (x) { case 1: {} /secretField/.test(y); }"),
            (4, 5, "const f = () => {}\n/secretField/.test(y);"),
            (6, 7, "while (x) { break\n/secretField/.test(y); }"),
            (8, 9, "while (y) { continue\n/secretField/.test(y); }"),
            (10, 11, "debugger\n/secretField/.test(y);"),
            (12, 13, "while (z) { break outer\n/secretField/.test(y); }"),
        ] {
            let result = verify(start, end, snippet);
            assert_eq!(
                result.drop_record().map(|dropped| dropped.drop_reason),
                Some(DropReason::AnchorMismatch),
                "line {start}: regex body must be masked, not a snippet mismatch"
            );
        }
        // A real declaration after the regex statements still anchors.
        assert!(
            verify(14, 14, "const secretField = 1;").is_kept(),
            "plain declaration must still anchor"
        );

        // Spread items are still regex literals, so neither body leaks.
        let spread_source = "const x = [.../a/, /b/];\n";
        let (_dir, spread_reader) = repo_with_file("spread.js", spread_source);
        for anchor in ["a", "b"] {
            let result = spread_reader.verify_element_citation(
                &request(
                    "route",
                    ElementKind::RequestField,
                    "/p",
                    cite("spread.js", 1, 1, "const x = [.../a/, /b/];"),
                    AnchorTarget::identifier(anchor),
                ),
                &rules,
            );
            assert_eq!(
                result.drop_record().map(|dropped| dropped.drop_reason),
                Some(DropReason::AnchorMismatch),
                "spread regex body {anchor} must be masked"
            );
        }
        // An arrow returning a parenthesized object still ends an expression,
        // so the following `/` is division and the trailing comment is stripped.
        assert!(
            !strip_comments_in(
                "const x = () => ({}) / 2; // secretField",
                AnchorLanguage::JavaScript
            )
            .contains("secretField")
        );
    }

    #[test]
    fn javascript_regex_closing_slash_before_comment_or_multiplier_is_preserved() {
        let source = "\
const x = /secretField/// comment
const y = /404/// comment
const z = /requireAuth/// comment
const r = /a/;// comment
const s = /a/ /* comment */
const m = /a/*2;
app.get('/real', h);
const after = 1;
";
        let (_dir, reader) = repo_with_file("regex-edge.js", source);
        let rules = AnchorRules::empty();
        let verify = |line: u32, snippet: &str, kind, target| {
            reader.verify_element_citation(
                &request(
                    "route",
                    kind,
                    "/p",
                    cite("regex-edge.js", line, line, snippet),
                    target,
                ),
                &rules,
            )
        };
        assert!(
            !verify(
                1,
                "const x = /secretField/// comment",
                ElementKind::RequestField,
                AnchorTarget::identifier("secretField"),
            )
            .is_kept()
        );
        assert!(
            !verify(
                2,
                "const y = /404/// comment",
                ElementKind::StatusCode,
                AnchorTarget::status_code(404),
            )
            .is_kept()
        );
        assert!(
            !verify(
                3,
                "const z = /requireAuth/// comment",
                ElementKind::Security,
                AnchorTarget::security(),
            )
            .is_kept()
        );
        assert!(
            !verify(
                4,
                "const r = /a/;// comment",
                ElementKind::RequestField,
                AnchorTarget::identifier("a"),
            )
            .is_kept()
        );
        assert!(
            !verify(
                5,
                "const s = /a/ /* comment */",
                ElementKind::RequestField,
                AnchorTarget::identifier("a"),
            )
            .is_kept()
        );
        assert!(
            !verify(
                6,
                "const m = /a/*2;",
                ElementKind::RequestField,
                AnchorTarget::identifier("a"),
            )
            .is_kept()
        );
        assert!(
            verify(
                7,
                "app.get('/real', h);",
                ElementKind::Operation,
                AnchorTarget::operation("GET", "/real"),
            )
            .is_kept()
        );
        assert!(
            verify(
                8,
                "const after = 1;",
                ElementKind::RequestField,
                AnchorTarget::identifier("after"),
            )
            .is_kept()
        );

        let stripped = strip_comments_in(
            "const x = /secretField/// comment\nconst y = 1;",
            AnchorLanguage::JavaScript,
        );
        assert_eq!(stripped, "const x = /secretField/\nconst y = 1;");
        let stripped = strip_comments_in(
            "const r = /a/;// comment\nconst s = /a/ /* comment */\nconst m = /a/*2;\nconst after = 1;",
            AnchorLanguage::JavaScript,
        );
        assert_eq!(
            stripped,
            "const r = /a/;\nconst s = /a/\nconst m = /a/*2;\nconst after = 1;"
        );
    }

    #[test]
    fn javascript_dollar_is_an_identifier_boundary() {
        let source = "\
const $id = 1;
const id$ = 2;
const id = 3;
const v = $404;
const $requireAuth = 1;
$requireAuth();
requireAuth();
const ok = 404;
";
        let (_dir, reader) = repo_with_file("dollar.js", source);
        let rules = AnchorRules::empty();
        let verify = |line: u32, snippet: &str, kind, target| {
            reader.verify_element_citation(
                &request(
                    "route",
                    kind,
                    "/p",
                    cite("dollar.js", line, line, snippet),
                    target,
                ),
                &rules,
            )
        };
        assert!(
            !verify(
                1,
                "const $id = 1;",
                ElementKind::RequestField,
                AnchorTarget::identifier("id"),
            )
            .is_kept()
        );
        assert!(
            !verify(
                2,
                "const id$ = 2;",
                ElementKind::RequestField,
                AnchorTarget::identifier("id"),
            )
            .is_kept()
        );
        assert!(
            verify(
                3,
                "const id = 3;",
                ElementKind::RequestField,
                AnchorTarget::identifier("id"),
            )
            .is_kept()
        );
        assert!(
            !verify(
                4,
                "const v = $404;",
                ElementKind::StatusCode,
                AnchorTarget::status_code(404),
            )
            .is_kept()
        );
        assert!(
            !verify(
                5,
                "const $requireAuth = 1;",
                ElementKind::Security,
                AnchorTarget::security(),
            )
            .is_kept()
        );
        assert!(
            !verify(
                6,
                "$requireAuth();",
                ElementKind::Security,
                AnchorTarget::security(),
            )
            .is_kept()
        );
        assert!(
            verify(
                7,
                "requireAuth();",
                ElementKind::Security,
                AnchorTarget::security(),
            )
            .is_kept()
        );
        assert!(
            verify(
                8,
                "const ok = 404;",
                ElementKind::StatusCode,
                AnchorTarget::status_code(404),
            )
            .is_kept()
        );
    }

    #[test]
    fn javascript_path_selection_and_public_helpers() {
        assert!(is_javascript_path(Path::new("a.js")));
        assert!(is_javascript_path(Path::new("a.ts")));
        assert!(is_javascript_path(Path::new("a.tsx")));
        assert!(!is_javascript_path(Path::new("a.rs")));
        assert!(!is_rust_path(Path::new("a.js")));
        let _ = AnchorLanguage::JavaScript;
    }
}

#[cfg(test)]
mod go_parameter_anchor_tests {
    use tempfile::tempdir;

    use super::*;
    use crate::core::evidence::ElementKind;
    use crate::core::fragment::SourceKind;

    fn repo_with_file(contents: &str) -> (tempfile::TempDir, CitationReader) {
        let dir = tempdir().expect("tempdir");
        std::fs::write(dir.path().join("main.go"), contents).expect("write");
        let reader = CitationReader::new(dir.path()).expect("reader");
        (dir, reader)
    }

    fn verify(reader: &CitationReader, line: u32, snippet: &str, name: &str) -> bool {
        reader
            .verify_element_citation(
                &ElementRequest::new(
                    "route:GET /x/{id}",
                    ElementKind::Param,
                    "/parameters/0",
                    SourceKind::LlmDraft,
                    Citation {
                        file: "main.go".to_owned(),
                        start_line: line,
                        end_line: line,
                        snippet: snippet.to_owned(),
                    },
                    AnchorTarget::identifier(name),
                ),
                &AnchorRules::empty(),
            )
            .is_kept()
    }

    #[test]
    fn go_parameter_lookups_anchor_but_arbitrary_strings_do_not() {
        let source = "package main\n\nimport (\n\t\"net/http\"\n\n\t\"github.com/go-chi/chi/v5\"\n)\n\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tid := chi.URLParam(r, \"id\")\n\tq := r.URL.Query().Get(\"q\")\n\thdr := r.Header.Get(\"X-Token\")\n\tpv := r.PathValue(\"slug\")\n\t_ = id\n\t_ = q\n\t_ = hdr\n\t_ = pv\n\tlog(\"id\")\n}\n";
        let (_dir, reader) = repo_with_file(source);
        assert!(verify(&reader, 10, "\tid := chi.URLParam(r, \"id\")", "id"));
        assert!(verify(&reader, 11, "\tq := r.URL.Query().Get(\"q\")", "q"));
        assert!(verify(
            &reader,
            12,
            "\thdr := r.Header.Get(\"X-Token\")",
            "X-Token"
        ));
        assert!(verify(&reader, 13, "\tpv := r.PathValue(\"slug\")", "slug"));
        // A plain string mention never anchors.
        assert!(!verify(&reader, 17, "\tlog(\"id\")", "id"));
        // The identifier in code still anchors normally.
        assert!(verify(
            &reader,
            10,
            "\tid := chi.URLParam(r, \"id\")",
            "chi"
        ));
    }
}
