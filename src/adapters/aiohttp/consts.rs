//! Module-level Python constant folding and URL value parsing shared by
//! `aiohttp` and `python-ha` discovery.

use crate::io::citation_reader::{
    PythonConstMap, eval_python_const_expr, eval_python_static_string_literal,
};

use super::lexer::{
    LiteralValue, MaskedLine, element_static_value, find_matching_bracket, is_ignorable_gap,
    logical_statement_end, parse_literal_after, skip_ws, split_top_level_elements,
};

pub(crate) type PyConstMap = PythonConstMap;

#[cfg(test)]
pub(crate) fn single_file_consts(rel: &str, source: &str) -> PyConstMap {
    crate::io::citation_reader::build_python_const_maps(&[(rel.to_owned(), source.to_owned())])
        .into_iter()
        .next()
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UrlValue {
    Missing,
    Dynamic,
    Static { path: String, line: usize },
}

impl UrlValue {
    pub(crate) fn static_path(&self) -> Option<&str> {
        match self {
            Self::Static { path, .. } => Some(path),
            Self::Missing | Self::Dynamic => None,
        }
    }

    pub(crate) fn line(&self) -> Option<usize> {
        match self {
            Self::Static { line, .. } => Some(*line),
            Self::Missing | Self::Dynamic => None,
        }
    }
}

/// The `extra_urls` declaration of one class: parsed entries plus the bracket
/// region when the value was a list/tuple literal (used for citation windows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExtraUrlDecl {
    pub(crate) entries: Vec<UrlValue>,
    pub(crate) range: Option<(usize, usize)>,
}

/// Fold a Python expression representing a route path or HTTP method name
/// against module-level string constants.
pub(crate) fn eval_string_expr(expr: &str, consts: &PyConstMap) -> Option<String> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(value) = eval_python_static_string_literal(trimmed) {
        return Some(value);
    }
    eval_python_const_expr(trimmed, consts)
}

/// Parse a `url = ...` value: one static literal, possibly wrapped in
/// parentheses across lines, or a constant/concat expression folded from
/// module-level string constants. Anything else is [`UrlValue::Dynamic`].
pub(crate) fn parse_url_value(
    masked: &[MaskedLine],
    lines: &[String],
    line_idx: usize,
    eq: usize,
    consts: &PyConstMap,
) -> (UrlValue, bool) {
    let text = &masked[line_idx].text;
    let pos = skip_ws(text, eq + 1);
    if text.as_bytes().get(pos) == Some(&b'(')
        && let Some((close_line, close_col)) =
            find_matching_bracket(masked, line_idx, pos, b'(', b')')
    {
        let joined = lines[line_idx..=close_line].join("\n");
        let close_offset: usize = lines[line_idx..close_line]
            .iter()
            .map(|line| line.len() + 1)
            .sum::<usize>()
            + close_col;
        if let Some((path, first)) = element_static_value(&joined[pos + 1..close_offset]) {
            return (
                UrlValue::Static {
                    path,
                    line: line_idx + joined[..pos + 1 + first].matches('\n').count(),
                },
                false,
            );
        }
    }
    if let LiteralValue::Static(path) = parse_literal_after(&lines[line_idx], eq + 1) {
        return (
            UrlValue::Static {
                path,
                line: line_idx,
            },
            false,
        );
    }
    let end = logical_statement_end(masked, line_idx);
    let joined = lines[line_idx..=end.min(lines.len().saturating_sub(1))].join("\n");
    let Some(expr) = joined.get(eq + 1..) else {
        return (UrlValue::Dynamic, false);
    };
    // Plain string literals (including implicit adjacent-literal
    // concatenation) are a static, non-folded URL, matching the reader's
    // `url_folded` classification.
    if let Some(path) = eval_python_static_string_literal(expr) {
        return (
            UrlValue::Static {
                path,
                line: line_idx,
            },
            false,
        );
    }
    match eval_python_const_expr(expr, consts) {
        Some(path) => (
            UrlValue::Static {
                path,
                line: line_idx,
            },
            true,
        ),
        None => (UrlValue::Dynamic, false),
    }
}

/// Parse an `extra_urls = [...]` / `extra_urls = (...)` value.
///
/// The bracket must directly follow `=` (whitespace allowed); the region is
/// split on top-level commas and each element is accepted only when it is
/// exactly static string literal(s) (implicit concatenation allowed).
pub(crate) fn parse_extra_urls(
    masked: &[MaskedLine],
    lines: &[String],
    line_idx: usize,
    eq: usize,
) -> ExtraUrlDecl {
    let text = &masked[line_idx].text;
    let pos = skip_ws(text, eq + 1);
    let (open, close) = match text.as_bytes().get(pos) {
        Some(b'[') => (b'[', b']'),
        Some(b'(') => (b'(', b')'),
        _ => {
            return ExtraUrlDecl {
                entries: vec![UrlValue::Dynamic],
                range: None,
            };
        }
    };
    let Some((close_line, close_col)) = find_matching_bracket(masked, line_idx, pos, open, close)
    else {
        return ExtraUrlDecl {
            entries: vec![UrlValue::Dynamic],
            range: None,
        };
    };
    let joined = lines[line_idx..=close_line].join("\n");
    let joined_masked: String = masked[line_idx..=close_line]
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let close_offset: usize = lines[line_idx..close_line]
        .iter()
        .map(|line| line.len() + 1)
        .sum::<usize>()
        + close_col;

    let mut entries = Vec::new();
    for (start, end) in split_top_level_elements(&joined_masked, pos + 1, close_offset) {
        let element = &joined[start..end];
        if is_ignorable_gap(element) {
            continue;
        }
        match element_static_value(element) {
            Some((path, first)) => {
                let line = line_idx + joined[..start + first].matches('\n').count();
                entries.push(UrlValue::Static { path, line });
            }
            None => entries.push(UrlValue::Dynamic),
        }
    }
    ExtraUrlDecl {
        entries,
        range: Some((line_idx, close_line)),
    }
}
