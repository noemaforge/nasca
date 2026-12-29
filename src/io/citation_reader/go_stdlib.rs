//! Anchor rules for Go `net/http` helpers whose wire contract is implicit in
//! the standard-library call:
//!
//! - `http.ServeContent` and `http.ServeFile` (issue #231): conditional and
//!   byte-range serving (`200`, `206`, `304`, `416`; request headers `Range`,
//!   `If-None-Match`; response headers `Accept-Ranges`, `Content-Range`).
//! - `http.Redirect` (issue #233): response header `Location`. The redirect
//!   status code (`301`/`302`/`303`/`307`/`308`) is explicit in the call
//!   argument and matched by the normal status-code anchor path.
//!
//! All matching runs over [`lex_go`]'s masked view so comments, interpreted
//! strings, raw backtick strings, and rune literals can never spoof a call.

use super::{AnchorLanguage, left_ident_boundary_in};
use crate::io::go_lex::lex_go;

/// Whether `text` contains a real Go selector call `http.<callee>(` outside
/// comments and string/rune literals.
///
/// Rejects bare calls (`myServeContent(`), nested selectors
/// (`foo.http.ServeContent(`), identifier prefixes (`myhttp.ServeContent(`),
/// and non-call references (`var f = http.ServeContent`).
fn has_go_http_call(text: &str, callee: &str) -> bool {
    let lexed = lex_go(text);
    let masked = lexed.masked.as_str();
    for (at, _) in masked.match_indices("http") {
        let after_http = at + "http".len();
        if !left_ident_boundary_in(masked, at, AnchorLanguage::Go)
            || masked[..at].trim_end().ends_with('.')
        {
            continue;
        }
        let Some(after_dot) = masked[after_http..].trim_start().strip_prefix('.') else {
            continue;
        };
        let Some(after_callee) = after_dot.trim_start().strip_prefix(callee) else {
            continue;
        };
        if after_callee
            .trim_start_matches([' ', '\t'])
            .starts_with('(')
        {
            return true;
        }
    }
    false
}

/// Whether `text` calls `http.ServeContent(` or `http.ServeFile(`.
pub(super) fn has_go_serve_content_or_file(text: &str) -> bool {
    has_go_http_call(text, "ServeContent") || has_go_http_call(text, "ServeFile")
}

/// Whether `text` calls `http.Redirect(`.
pub(super) fn has_go_redirect(text: &str) -> bool {
    has_go_http_call(text, "Redirect")
}

/// Implicit status codes produced by Go's `http.ServeContent` / `http.ServeFile`.
///
/// Unrelated codes (`201`, `400`, `404`, `500`, ...) are never anchored here.
pub(super) fn go_stdlib_status_anchor(text: &str, code: u16) -> bool {
    matches!(code, 200 | 206 | 304 | 416) && has_go_serve_content_or_file(text)
}

/// Request headers inspected by Go's `http.ServeContent` / `http.ServeFile`.
///
/// Only wired into `ParameterLocation::Header` parameter verification — never
/// into `AnchorTarget::ApiKey` / `HeaderUse::Read` security verification.
pub(super) fn go_stdlib_request_header_anchor(text: &str, name: &str) -> bool {
    (name.eq_ignore_ascii_case("Range") || name.eq_ignore_ascii_case("If-None-Match"))
        && has_go_serve_content_or_file(text)
}

/// Response headers emitted by Go's `http.ServeContent`, `http.ServeFile`, and
/// `http.Redirect`.
///
/// Only wired into `HeaderUse::Set` response-header verification — never into
/// `HeaderUse::Read`, `ParameterLocation::Header`, or `AnchorTarget::ApiKey`.
pub(super) fn go_stdlib_response_header_anchor(text: &str, name: &str) -> bool {
    if (name.eq_ignore_ascii_case("Accept-Ranges") || name.eq_ignore_ascii_case("Content-Range"))
        && has_go_serve_content_or_file(text)
    {
        return true;
    }
    name.eq_ignore_ascii_case("Location") && has_go_redirect(text)
}
