use super::*;

use crate::core::citation::CitationFacts;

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
pub(super) fn relocate_in_lines(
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
pub(super) fn check_range_and_snippet(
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

pub(super) fn check_range_and_snippet_with_options(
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

pub(super) fn lines_match(
    file_lines: &[&[u8]],
    snippet_lines: &[&[u8]],
    ignore_indent: bool,
) -> bool {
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
pub(super) fn normalized_lines(content: &[u8]) -> Vec<&[u8]> {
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
