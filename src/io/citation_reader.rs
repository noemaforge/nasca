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

mod anchors;
mod bindings;
mod cli_anchors;
mod comments;
mod file_anchors;
mod framework_routes;
mod go_routes;
mod go_stdlib;
mod js_routes;
mod operation;
mod python_consts;
mod python_routes;
mod reader;
mod rules;
mod rust_routes;
mod sqlite_anchors;
mod sse_anchors;
mod string_scan;
mod token_match;
mod verify_content;

pub use crate::core::fragment::Citation;

use anchors::{
    MAX_HEADER_BINDING_BYTES, MAX_HEADER_BINDING_FILES, MAX_HEADER_BINDING_PARENT_LEVELS,
    blood_declared_namespace, blood_referenced_prefixes, constraint_anchor_matches_in,
    contains_rust_key_value_lookup, cookie_anchor_matches_in, cookie_anchor_matches_with,
    cookie_parameter_anchor_matches_with, enclosing_callee, go_import_paths,
    header_anchor_matches_in, header_anchor_matches_with, list_same_ext_siblings, literal_spans,
    lookup_syntax,
};
pub use anchors::{
    PYTHON_RETURN_MARKER, identifier_anchor_matches, identifier_anchor_matches_in,
    identifier_occurs_in_code, implicit_ok_marker_applies, parameter_anchor_matches_in,
    security_anchor_matches, security_anchor_matches_in, status_code_anchor_matches,
    status_code_anchor_matches_in,
};
pub use cli_anchors::{
    CliAnchorError, CliCitationCheck, verify_cli_citation, verify_cli_citation_with_reader,
};
pub(crate) use comments::constraint_source;
pub use comments::{
    anchor_language, anchor_text_for_span, is_go_path, is_javascript_path, is_python_path,
    is_rust_path, strip_comments, strip_comments_in,
};
use comments::{join_trimmed, scan_file};
pub use file_anchors::{
    FileAnchorError, FileAnchorTarget, FileCitationCheck, is_fixture_path, verify_file_citation,
    verify_file_citation_with_reader,
};
use framework_routes::{django_inline_route_matches, gleam_segment_route_matches};
use go_routes::{go_anchor_text, go_matching_paren, go_operation_anchor_matches};
use go_stdlib::{
    go_stdlib_request_header_anchor, go_stdlib_response_header_anchor, go_stdlib_status_anchor,
};
use js_routes::{
    closing_js_double_quote, express_operation_anchor_matches, js_matching_paren,
    js_skip_literal_at, js_string_literal_at, js_strip_comments_preserve_len,
    scan_js_regex_literal, scan_js_template_span,
};
use operation::{
    assignment_eq_position, handler_definition_matches, line_ranges, literal_span, matching_paren,
};
pub use operation::{
    operation_anchor_matches, operation_anchor_matches_in, operation_anchor_matches_template,
};
#[cfg(test)]
pub(crate) use python_consts::build_python_const_maps;
pub(crate) use python_consts::{
    PythonConstMap, eval_python_const_expr, eval_python_static_string_literal, python_module_name,
    resolve_python_const_maps_for_repo, resolve_python_consts_for_repo, scan_python_module,
};
use python_consts::{
    py_eval_adjacent_string_literals, py_skip_string_at, py_strip_comments_preserve_len,
    python_logical_statement_end,
};
use python_routes::{
    fastapi_operation_anchor_matches, find_top_level_assign_eq, python_class_blocks,
    python_class_body_routes, python_class_operation_anchor_matches,
    python_extra_url_literal_paths, trim_trailing_slash,
};
pub use reader::{
    CitationCheck, CitationError, CitationFailure, CitationReader, DependencyOutcome,
    DependencyStaleReason,
};
pub use rules::{
    AnchorLanguage, AnchorPredicate, AnchorRules, AnchorTarget, DroppedElement, ElementBatchResult,
    ElementRequest, ElementResult, LanguageAnchorPredicate, MAX_SPAN_LINE_DIFF, VerifiedElement,
    citation_to_json_string,
};
use rust_routes::{
    first_top_level_comma, rust_block_comment_end, rust_path_parts, rust_path_parts_match,
    rust_visible_consts, skip_rust_trivia,
};
pub use sqlite_anchors::{
    SqliteAnchorError, SqliteAnchorTarget, SqliteCitationCheck, SqliteContractCitationReport,
    SqliteElementCitationFailure, read_confined_sqlite_file, verify_sqlite_citation,
    verify_sqlite_citation_with_reader, verify_sqlite_contract_citations,
};
use sse_anchors::{
    sse_event_anchor_matches_with, sse_heartbeat_anchor_matches_in,
    sse_reconnect_anchor_matches_in, sse_reconnect_anchor_matches_with,
};
use string_scan::{
    StringSpan, closed_literal_at, closing_double_quote, closing_js_single_quote,
    closing_python_quote_on_line, closing_quote_index, closing_single_quote_on_line,
    find_raw_string_close, find_string_spans, is_ident_byte, is_ident_char_in, left_ident_boundary,
    left_ident_boundary_in, next_char_boundary, python_string_start_at, right_ident_boundary,
    right_ident_boundary_in, rust_raw_string_prefix, scan_python_string_literal,
    skip_string_literal_at, string_literal_at,
};
use token_match::{
    contains_bounded_token, contains_go_json_tag_wire_name, contains_identifier_outside_strings,
    contains_number_literal, contains_python_alias_wire_name, contains_quoted_key,
    contains_serde_wire_name, has_method_call_syntax, occurrence_in_string,
};
use verify_content::{check_range_and_snippet, normalized_lines, relocate_in_lines};
pub use verify_content::{
    citation_content_spans_with_options, relocate_citation_content,
    relocate_citation_content_with_options, verify_citation_content,
    verify_citation_content_with_options, verify_citation_location_with_options,
};
pub(crate) use verify_content::{
    citation_spans_in_normalized_lines, normalized_content_lines, normalized_snippet_lines,
    snippet_exceeds_span_cap,
};

#[cfg(test)]
use crate::core::citation::{CitationFacts, DropReason};
#[cfg(test)]
use crate::core::fragment::description_allowed;
#[cfg(test)]
use crate::io::store::DropRecord;
#[cfg(test)]
use std::fs;
#[cfg(test)]
use std::io::ErrorKind;
#[cfg(test)]
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

#[cfg(test)]
mod go_parameter_anchor_tests;
