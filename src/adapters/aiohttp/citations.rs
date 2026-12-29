//! Shared citation window selection, anchor verification, exclusion helpers,
//! and status/implicit-OK anchor tables for `aiohttp` and `python-ha`.

use std::collections::HashSet;

use crate::adapters::{AdapterExclusion, route_key};
use crate::core::discovery::{Method, RouteKey};
use crate::core::fragment::{Citation, is_valid_route_path};
use crate::io::citation_reader::{
    AnchorLanguage, MAX_SPAN_LINE_DIFF, operation_anchor_matches_in, strip_comments,
};

use super::ha_views::{ClassDecl, MethodDecl};

pub(crate) const REASON_MISSING_URL: &str = "missing_url";
pub(crate) const REASON_DYNAMIC_URL: &str = "dynamic_url";
pub(crate) const REASON_MISSING_METHODS: &str = "missing_methods";
pub(crate) const REASON_INVALID_URL: &str = "invalid_url";
/// Route path uses a framework form OpenAPI cannot express faithfully
/// (wildcard/catch-all); reported instead of inventing a path.
pub(crate) const REASON_UNSUPPORTED_PATH_TEMPLATE: &str = "unsupported_path_template";
pub(crate) const REASON_OPERATION_SPAN_CAP: &str = "operation_citation_exceeds_span_cap";
pub(crate) const REASON_OPERATION_ANCHOR: &str = "operation_anchor_unavailable";
pub(crate) const REASON_HANDLER_SPAN_CAP: &str = "handler_citation_exceeds_span_cap";

/// Wildcard exclusion path used when a view declares no static URL.
pub(crate) const UNKNOWN_PATH: &str = "/*";
/// Sentinel exclusion path used for a computed/f-string `url`.
///
/// The hyphen makes `<dynamic-url>` a non-simple-identifier segment, so
/// [`crate::adapters::canonical_route_path`] leaves it literal instead of
/// collapsing it to `{}` (it therefore cannot collide with a real placeholder
/// route like `/{id}`).
pub(crate) const DYNAMIC_PATH: &str = "/<dynamic-url>";

/// Implicit-200 return-expression markers for Home Assistant views.
pub(crate) const HA_IMPLICIT_OK_MARKERS: &[&str] =
    &["self.json(", "self.json_message(", "web.Response("];

/// Implicit-200 return-expression markers for generic `aiohttp` handlers.
pub(crate) const AIOHTTP_IMPLICIT_OK_MARKERS: &[&str] = &["web.json_response(", "web.Response("];

/// Python `HTTPStatus` symbol spellings accepted for `code`.
///
/// Only the blueprint's `HTTPStatus.X` spelling is emitted. `http.HTTPStatus.X`
/// and Django-style `status.HTTP_404_NOT_FOUND` spellings are intentionally not
/// included; numeric literals still anchor those status codes.
pub(crate) fn status_symbols_for(code: u16) -> &'static [&'static str] {
    match code {
        200 => &["HTTPStatus.OK"],
        201 => &["HTTPStatus.CREATED"],
        202 => &["HTTPStatus.ACCEPTED"],
        204 => &["HTTPStatus.NO_CONTENT"],
        400 => &["HTTPStatus.BAD_REQUEST"],
        401 => &["HTTPStatus.UNAUTHORIZED"],
        403 => &["HTTPStatus.FORBIDDEN"],
        404 => &["HTTPStatus.NOT_FOUND"],
        405 => &["HTTPStatus.METHOD_NOT_ALLOWED"],
        409 => &["HTTPStatus.CONFLICT"],
        422 => &["HTTPStatus.UNPROCESSABLE_ENTITY"],
        429 => &["HTTPStatus.TOO_MANY_REQUESTS"],
        500 => &["HTTPStatus.INTERNAL_SERVER_ERROR"],
        502 => &["HTTPStatus.BAD_GATEWAY"],
        503 => &["HTTPStatus.SERVICE_UNAVAILABLE"],
        504 => &["HTTPStatus.GATEWAY_TIMEOUT"],
        _ => &[],
    }
}

/// Build a citation for the 0-based inclusive line range `start..=end`,
/// clamping to the file and to the anti-gaming span cap.
pub(crate) fn build_citation(lines: &[String], rel: &str, start: usize, end: usize) -> Citation {
    if lines.is_empty() {
        return Citation {
            file: rel.to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: String::new(),
        };
    }
    let last = lines.len() - 1;
    let start = start.min(last);
    let end = end
        .min(start + MAX_SPAN_LINE_DIFF as usize)
        .min(last)
        .max(start);
    Citation {
        file: rel.to_owned(),
        start_line: (start + 1) as u32,
        end_line: (end + 1) as u32,
        snippet: lines[start..=end].join("\n"),
    }
}

/// Build a citation for the 0-based inclusive line range `start..=end`,
/// clamping to the file and to the anti-gaming span cap while keeping the
/// anchor line inside the span.
pub(crate) fn clamped_citation(
    lines: &[String],
    rel: &str,
    start: usize,
    end: usize,
    anchor: usize,
) -> Citation {
    if lines.is_empty() {
        return build_citation(lines, rel, 0, 0);
    }
    let cap = MAX_SPAN_LINE_DIFF as usize;
    let last = lines.len() - 1;
    let anchor = anchor.min(last);
    let mut start = start.min(anchor);
    let mut end = end.max(anchor).min(last);
    if anchor.saturating_sub(start) > cap {
        start = anchor;
    }
    if end.saturating_sub(start) > cap {
        end = start + cap;
    }
    build_citation(lines, rel, start, end)
}

pub(crate) fn span_fits(start: usize, end: usize) -> bool {
    let (low, high) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    high - low <= MAX_SPAN_LINE_DIFF as usize
}

/// Push an exclusion, validating its path first: an invalid path would abort
/// registry discovery, so it is reported as `/*` with reason `invalid_url`.
pub(crate) fn push_exclusion(
    exclusions: &mut Vec<AdapterExclusion>,
    seen: &mut HashSet<RouteKey>,
    method: Method,
    path: &str,
    reason: &str,
) {
    let (path, reason) = if is_valid_route_path(path) {
        (path, reason)
    } else {
        (UNKNOWN_PATH, REASON_INVALID_URL)
    };
    if seen.insert(route_key(method, path)) {
        exclusions.push(AdapterExclusion::new(method, path, reason));
    }
}

/// Pick the smallest deterministic window around the class header, URL
/// declaration and handler signature that passes the operation anchor gate.
pub(crate) fn select_operation_citation(
    lines: &[String],
    rel: &str,
    class: &ClassDecl,
    method: &MethodDecl,
    path: &str,
    path_line: usize,
    allow_handler_fallback: bool,
) -> Option<Citation> {
    let mut windows: Vec<(usize, usize)> = Vec::new();
    let mut add = |a: usize, b: usize| {
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        if span_fits(start, end) {
            windows.push((start, end));
        }
    };
    add(class.header_line, method.sig_end_line);
    add(class.header_line, method.def_line);
    // A URL declared after the handler is only covered by a class-header
    // window ending at the URL line.
    add(class.header_line, path_line.max(method.sig_end_line));
    if let Some(url_line) = class.url.line() {
        add(url_line, method.sig_end_line);
        add(url_line, method.def_line);
    }
    if let Some(extra_range) = extra_url_range(class) {
        let (extra_start, extra_end) = extra_range;
        add(extra_start, method.sig_end_line);
        add(extra_start, method.def_line);
        add(method.def_line, extra_end);
        if path_line >= extra_start && path_line <= extra_end {
            add(extra_start, path_line.max(method.sig_end_line));
        }
    }
    add(method.def_line, method.sig_end_line);
    add(path_line, method.def_line);
    add(path_line, method.sig_end_line);
    windows.sort_by_key(|&(start, end)| (end - start, start, end));
    windows.dedup();

    for (start, end) in windows {
        let citation = build_citation(lines, rel, start, end);
        let stripped = strip_comments(&citation.snippet, false);
        if operation_anchor_matches_in(
            &stripped,
            method.method.as_str(),
            path,
            AnchorLanguage::Python,
        ) {
            return Some(citation);
        }
    }
    if allow_handler_fallback && span_fits(method.def_line, method.sig_end_line) {
        // Multi-method views and folded-constant URLs are verified against
        // their enclosing class block by the citation reader even when the
        // URL declaration and handler are farther apart than the span cap.
        let (start, end) = if span_fits(path_line, method.sig_end_line) {
            let (low, high) = if path_line <= method.sig_end_line {
                (path_line, method.sig_end_line)
            } else {
                (method.sig_end_line, path_line)
            };
            (low, high)
        } else {
            (method.def_line, method.sig_end_line)
        };
        return Some(build_citation(lines, rel, start, end));
    }
    None
}

/// Select the smallest `<= 16`-line citation window around an `aiohttp` route
/// registration (and optionally the handler/class line) that passes
/// [`operation_anchor_matches_in`] under [`AnchorLanguage::Python`].
pub(crate) fn select_aiohttp_operation_citation(
    lines: &[String],
    rel: &str,
    decl_start: usize,
    decl_end: usize,
    context_end: Option<usize>,
    method: Method,
    path: &str,
) -> Result<Citation, &'static str> {
    if !span_fits(decl_start, decl_end) {
        return Err(REASON_OPERATION_SPAN_CAP);
    }
    let mut windows: Vec<(usize, usize)> = vec![(decl_start, decl_end)];
    if let Some(end) = context_end
        && end >= decl_end
        && span_fits(decl_start, end)
    {
        windows.push((decl_start, end));
    }
    windows.sort_by_key(|&(start, end)| (end - start, start, end));
    windows.dedup();
    for (start, end) in windows {
        let citation = build_citation(lines, rel, start, end);
        let stripped = strip_comments(&citation.snippet, false);
        if operation_anchor_matches_in(&stripped, method.as_str(), path, AnchorLanguage::Python) {
            return Ok(citation);
        }
    }
    Err(REASON_OPERATION_ANCHOR)
}

fn extra_url_range(class: &ClassDecl) -> Option<(usize, usize)> {
    class.extra_urls.as_ref().and_then(|extra| extra.range)
}

/// The entry's own line decides the reason: only a path/handler pair that
/// cannot fit in one window is a span-cap failure.
pub(crate) fn operation_exclusion_reason(method: &MethodDecl, path_line: usize) -> &'static str {
    if path_line.abs_diff(method.def_line) > MAX_SPAN_LINE_DIFF as usize {
        REASON_OPERATION_SPAN_CAP
    } else {
        REASON_OPERATION_ANCHOR
    }
}
