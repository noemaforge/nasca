//! Rule-5 citation anchors for Server-Sent Events (SSE) contracts (issue #222):
//!
//! - [`AnchorTarget::SseEvent`] — matches SSE event-name emissions in Go,
//!   Blood, and generic JS/Rust/Python code while rejecting comments,
//!   unrelated prose strings, and non-matching event names.
//! - [`AnchorTarget::SseHeartbeat`] — matches SSE comment heartbeat frame
//!   literals (e.g. `": ping"`, `": keepalive"`) inside code string literals.
//! - [`AnchorTarget::SseReconnect`] — reuses header-read anchors for
//!   `"Last-Event-ID"` with repo-confined constant binding resolution.

use super::*;
use crate::core::param_source::{self, HeaderUse};
use std::collections::BTreeMap;

/// Header name checked by [`AnchorTarget::SseReconnect`].
pub(super) const LAST_EVENT_ID_HEADER: &str = "Last-Event-ID";

/// Split a raw source string literal content into logical SSE lines, handling
/// both actual newlines (raw/backtick strings) and escaped `\n` / `\r`
/// sequences inside interpreted string literals.
fn split_sse_literal_lines(content: &str, is_raw: bool) -> Vec<&str> {
    if is_raw {
        return content
            .split(['\n', '\r'])
            .filter(|line| !line.is_empty())
            .collect();
    }
    let mut lines = Vec::new();
    let bytes = content.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' || bytes[i] == b'\r' {
            if i > start {
                lines.push(&content[start..i]);
            }
            i += 1;
            start = i;
            continue;
        }
        if bytes[i] == b'\\'
            && i + 1 < bytes.len()
            && (bytes[i + 1] == b'n' || bytes[i + 1] == b'r')
        {
            if i > start {
                lines.push(&content[start..i]);
            }
            i += 2;
            start = i;
            continue;
        }
        i += 1;
    }
    if start < bytes.len() {
        lines.push(&content[start..]);
    }
    lines
}

fn is_raw_literal(text: &str, span: &StringSpan, language: AnchorLanguage) -> bool {
    if language == AnchorLanguage::Go && span.quote == b'`' {
        return true;
    }
    if language == AnchorLanguage::Rust && span.quote == b'"' {
        let quote_start = span.content_start.saturating_sub(1);
        let before = text[..quote_start].trim_end_matches('#');
        if let Some(prefix) = before.strip_suffix('r') {
            return prefix.is_empty()
                || !prefix
                    .chars()
                    .next_back()
                    .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_');
        }
    }
    false
}

/// Whether a bare SSE literal (`event: <name>` or `: ping`) has framing
/// newlines or appears in an actual stream write/emit context (rejecting
/// standalone prose/doc/log literals like `const doc = "event: progress"` or
/// `log.Println(": ping")`).
fn literal_has_sse_frame_context(
    text: &str,
    span: &StringSpan,
    content: &str,
    is_raw: bool,
) -> bool {
    let has_newline = if is_raw {
        content.contains(['\n', '\r'])
    } else {
        content.contains(['\n', '\r']) || content.contains("\\n") || content.contains("\\r")
    };
    if has_newline {
        return true;
    }
    let quote_start = span.content_start.saturating_sub(1);
    let before = &text[..quote_start];
    let line_start = before.rfind('\n').map_or(0, |pos| pos + 1);
    let line_prefix = before[line_start..].trim_start();
    if line_prefix.starts_with("yield ")
        || line_prefix.starts_with("yield\t")
        || line_prefix.contains("log.")
        || line_prefix.contains("logger.")
        || line_prefix.contains("console.")
        || line_prefix.contains("Println(")
        || line_prefix.contains("println!(")
        || line_prefix.contains("eprintln!(")
    {
        return line_prefix.starts_with("yield");
    }
    let trimmed = before.trim_end();
    if let Some(open_paren) = trimmed.rfind('(') {
        let callee: String = trimmed[..open_paren]
            .trim_end()
            .chars()
            .rev()
            .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        return matches!(
            callee.as_str(),
            "write"
                | "Write"
                | "WriteString"
                | "write_all"
                | "write_str"
                | "Fprint"
                | "Fprintf"
                | "Fprintln"
                | "Sprintf"
                | "send"
                | "Send"
                | "emit"
                | "Emit"
                | "write_event"
                | "writeEvent"
                | "WriteEvent"
                | "write_raw"
                | "writeRaw"
                | "WriteRaw"
                | "push"
        );
    }
    false
}

/// Extract simple local `const` / `let` / `:=` string bindings from the
/// comment-stripped span itself (for single-span const-bound event names).
fn extract_local_string_bindings(
    text: &str,
    spans: &[StringSpan],
    extra: Option<&param_source::ExtractedBindings>,
) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Some(extra) = extra {
        let bindings = extra.clone().into_bindings();
        let mut lits: BTreeMap<String, String> = BTreeMap::new();
        let mut aliases: BTreeMap<String, String> = BTreeMap::new();
        for entry in bindings {
            match entry.rhs {
                param_source::ConstRhs::Lit(value) => {
                    lits.entry(entry.name).or_insert(value);
                }
                param_source::ConstRhs::Alias(target) => {
                    aliases.entry(entry.name).or_insert(target);
                }
            }
        }
        for (name, value) in &lits {
            map.insert(name.clone(), value.clone());
        }
        for name in aliases.keys() {
            let mut cur = name.as_str();
            for _ in 0..8 {
                if let Some(val) = lits.get(cur) {
                    map.insert(name.clone(), val.clone());
                    break;
                }
                match aliases.get(cur) {
                    Some(next) if next != cur => cur = next.as_str(),
                    _ => break,
                }
            }
        }
    }
    for span in spans {
        let quote_start = span.content_start.saturating_sub(1);
        let before = text[..quote_start].trim_end();
        let Some(lhs) = before
            .strip_suffix(":=")
            .or_else(|| before.strip_suffix('='))
        else {
            continue;
        };
        let lhs = lhs.trim_end();
        let lhs = lhs.strip_suffix("string").map_or(lhs, str::trim_end);
        let name: String = lhs
            .chars()
            .rev()
            .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if name.is_empty() {
            continue;
        }
        let prefix = lhs[..lhs.len().saturating_sub(name.len())].trim_end();
        if prefix.is_empty()
            || prefix.ends_with("const")
            || prefix.ends_with("let")
            || prefix.ends_with("var")
            || prefix.ends_with("mut")
            || prefix.ends_with("final")
            || prefix.ends_with("static")
            || prefix.ends_with('\n')
            || prefix.ends_with(';')
        {
            let value = text[span.content_start..span.content_end].to_owned();
            map.insert(name, value);
        }
    }
    map
}

/// Whether `line` is an exact SSE `event: <name>` frame field line.
fn line_matches_sse_event(line: &str, event_name: &str) -> bool {
    let Some(rest) = line.strip_prefix("event:") else {
        return false;
    };
    let rest = rest.strip_prefix(' ').unwrap_or(rest);
    rest == event_name
}

/// Whether `line` is an exact SSE `event: %s` format line.
fn line_is_sse_event_format(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("event:") else {
        return false;
    };
    let rest = rest.strip_prefix(' ').unwrap_or(rest);
    matches!(rest, "%s" | "%v" | "%q" | "{}" | "{event}" | "${event}")
}

/// Whether `text` after a format literal passes `event_name` (either as a
/// literal or via a resolved constant/binding).
fn format_arg_matches_event(
    after_literal: &str,
    event_name: &str,
    bindings: &BTreeMap<String, String>,
    all_spans: &[StringSpan],
    text: &str,
    lit_end: usize,
) -> bool {
    let after = after_literal.trim_start();
    let Some(args) = after.strip_prefix(',') else {
        return false;
    };
    let args = args.trim_start();
    // Direct string literal argument: fmt.Fprintf(w, "event: %s\n", "progress")
    for span in all_spans {
        let qstart = span.content_start.saturating_sub(1);
        if qstart >= lit_end {
            let gap = text[lit_end..qstart].trim();
            if gap == "," && &text[span.content_start..span.content_end] == event_name {
                return true;
            }
        }
    }
    // Identifier / qualified constant argument: fmt.Fprintf(w, "event: %s\n", evProgress)
    let token: String = args
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '.')
        .collect();
    if token.is_empty() {
        return false;
    }
    if bindings.get(&token).is_some_and(|v| v == event_name) {
        return true;
    }
    if let Some((_, short)) = token.rsplit_once('.')
        && bindings.get(short).is_some_and(|v| v == event_name)
    {
        return true;
    }
    false
}

/// Check whether `literal` appears as the value of an SSE event struct field
/// (e.g. `Event: "progress"`, `event: "progress"`, `event="progress"`,
/// `.event("progress")`, `sse_event("progress", ...)`).
fn literal_is_sse_event_field(
    text: &str,
    span: &StringSpan,
    event_name: &str,
    language: AnchorLanguage,
) -> bool {
    if &text[span.content_start..span.content_end] != event_name {
        return false;
    }
    let quote_start = span.content_start.saturating_sub(1);
    let before = text[..quote_start].trim_end();
    // Struct/object field: `event: "name"`, `Event: "name"`, `EventName: "name"`, `event="name"`
    if let Some(lhs) = before
        .strip_suffix(':')
        .or_else(|| before.strip_suffix('='))
    {
        let lhs = lhs.trim_end();
        let field: String = lhs
            .chars()
            .rev()
            .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if matches!(
            field.as_str(),
            "event" | "Event" | "event_name" | "eventName" | "EventName"
        ) {
            return true;
        }
        // In Blood/Go SSE struct literals, allow `name:` ONLY when the enclosing
        // line/block names an SSE event type (`SseEvent` / `SSEEvent`).
        if field == "name" {
            let line_context = &text[..lhs.len()];
            let mut recent_start = line_context.len().saturating_sub(120);
            while !line_context.is_char_boundary(recent_start) {
                recent_start += 1;
            }
            let recent = &line_context[recent_start..];
            if recent.contains("SseEvent")
                || recent.contains("SSEEvent")
                || recent.contains("sse_event")
            {
                return true;
            }
        }
    }
    // Method/helper call: `.event("name")`, `sse_event("name", ...)`, `writeEvent(w, "name", ...)`
    let _ = language;
    if let Some(before_paren) = before.strip_suffix('(') {
        let callee: String = before_paren
            .trim_end()
            .chars()
            .rev()
            .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if matches!(
            callee.as_str(),
            "event"
                | "Event"
                | "sse_event"
                | "SseEvent"
                | "SSEEvent"
                | "emit_event"
                | "emitEvent"
                | "EmitEvent"
                | "send_event"
                | "sendEvent"
                | "SendEvent"
                | "write_event"
                | "writeEvent"
                | "WriteEvent"
        ) {
            return true;
        }
    }
    if let Some(comma_idx) = before.rfind(',') {
        let before_comma = &before[..comma_idx];
        if let Some(open_idx) = before_comma.rfind('(') {
            let callee: String = before_comma[..open_idx]
                .trim_end()
                .chars()
                .rev()
                .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            if matches!(
                callee.as_str(),
                "write_event"
                    | "writeEvent"
                    | "WriteEvent"
                    | "send_event"
                    | "sendEvent"
                    | "SendEvent"
                    | "emit_event"
                    | "emitEvent"
                    | "EmitEvent"
            ) {
                return true;
            }
        }
    }
    false
}

/// Check whether an identifier referencing a const bound to `event_name`
/// appears in an SSE event field/helper position.
fn const_binding_in_sse_event_field(
    text: &str,
    event_name: &str,
    bindings: &BTreeMap<String, String>,
    spans: &[StringSpan],
) -> bool {
    for (ident, value) in bindings {
        if value != event_name || ident.is_empty() {
            continue;
        }
        let mut search_from = 0usize;
        while let Some(rel) = text[search_from..].find(ident.as_str()) {
            let pos = search_from + rel;
            let end = pos + ident.len();
            search_from = end;
            // Skip occurrences inside string literals.
            if spans
                .iter()
                .any(|s| pos >= s.content_start && pos < s.content_end)
            {
                continue;
            }
            // Enforce identifier boundaries.
            let left_ok = pos == 0
                || !text[..pos]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
            let right_ok = end == text.len()
                || !text[end..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
            if !left_ok || !right_ok {
                continue;
            }
            let before = text[..pos].trim_end();
            // Handle qualified access like `pkg.EventProgress`
            let before = if let Some(dot_lhs) = before.strip_suffix('.') {
                let prefix_end = dot_lhs
                    .char_indices()
                    .rev()
                    .find(|&(_, c)| !c.is_ascii_alphanumeric() && c != '_' && c != '.')
                    .map_or(0, |(idx, c)| idx + c.len_utf8());
                dot_lhs[..prefix_end].trim_end()
            } else {
                before
            };
            if let Some(lhs) = before
                .strip_suffix(':')
                .or_else(|| before.strip_suffix('='))
            {
                let field: String = lhs
                    .trim_end()
                    .chars()
                    .rev()
                    .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                if matches!(
                    field.as_str(),
                    "event" | "Event" | "event_name" | "eventName" | "EventName"
                ) {
                    return true;
                }
            }
            if let Some(before_paren) = before.strip_suffix('(') {
                let callee: String = before_paren
                    .trim_end()
                    .chars()
                    .rev()
                    .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                if matches!(
                    callee.as_str(),
                    "event"
                        | "Event"
                        | "sse_event"
                        | "SseEvent"
                        | "SSEEvent"
                        | "emit_event"
                        | "emitEvent"
                        | "EmitEvent"
                        | "send_event"
                        | "sendEvent"
                        | "SendEvent"
                        | "write_event"
                        | "writeEvent"
                        | "WriteEvent"
                ) {
                    return true;
                }
            }
        }
    }
    false
}

/// Whether comment-stripped `text` proves SSE event `event_name` is emitted.
#[must_use]
pub(super) fn sse_event_anchor_matches_with(
    text: &str,
    event_name: &str,
    language: AnchorLanguage,
    extra: Option<&param_source::ExtractedBindings>,
) -> bool {
    if event_name.is_empty() {
        return false;
    }
    let spans = find_string_spans(text, language);
    let bindings = extract_local_string_bindings(text, &spans, extra);
    for span in &spans {
        let content = &text[span.content_start..span.content_end];
        let is_raw = is_raw_literal(text, span, language);
        let lines = split_sse_literal_lines(content, is_raw);
        let framed_ok = literal_has_sse_frame_context(text, span, content, is_raw);
        if framed_ok {
            for line in &lines {
                if line_matches_sse_event(line, event_name) {
                    return true;
                }
                if line_is_sse_event_format(line) {
                    let lit_end = (span.content_end + 1).min(text.len());
                    if format_arg_matches_event(
                        &text[lit_end..],
                        event_name,
                        &bindings,
                        &spans,
                        text,
                        lit_end,
                    ) {
                        return true;
                    }
                }
            }
        }
        if literal_is_sse_event_field(text, span, event_name, language) {
            return true;
        }
    }
    const_binding_in_sse_event_field(text, event_name, &bindings, &spans)
}

/// Whether comment-stripped `text` proves SSE heartbeat comment `comment` is
/// emitted as a code string literal (never a source comment).
#[must_use]
pub(super) fn sse_heartbeat_anchor_matches_in(
    text: &str,
    comment: &str,
    language: AnchorLanguage,
) -> bool {
    let expected = comment.trim();
    if expected.is_empty() {
        return false;
    }
    let expected_body = expected.strip_prefix(':').map_or(expected, str::trim);
    if expected_body.is_empty() {
        return false;
    }
    let spans = find_string_spans(text, language);
    for span in &spans {
        let content = &text[span.content_start..span.content_end];
        let is_raw = is_raw_literal(text, span, language);
        if !literal_has_sse_frame_context(text, span, content, is_raw) {
            continue;
        }
        for line in split_sse_literal_lines(content, is_raw) {
            if let Some(after_colon) = line.strip_prefix(':')
                && after_colon.trim() == expected_body
            {
                return true;
            }
        }
    }
    false
}

/// Whether comment-stripped `text` proves `Last-Event-ID` is read for SSE
/// reconnect support.
#[must_use]
pub(super) fn sse_reconnect_anchor_matches_in(text: &str, language: AnchorLanguage) -> bool {
    header_anchor_matches_in(text, LAST_EVENT_ID_HEADER, HeaderUse::Read, false, language)
}

/// Like [`sse_reconnect_anchor_matches_in`], merging repo-confined header
/// constant bindings.
#[must_use]
pub(super) fn sse_reconnect_anchor_matches_with(
    text: &str,
    language: AnchorLanguage,
    extra: &param_source::ExtractedBindings,
) -> bool {
    header_anchor_matches_with(
        text,
        LAST_EVENT_ID_HEADER,
        HeaderUse::Read,
        false,
        language,
        extra,
    )
}
