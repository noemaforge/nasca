use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::core::citation::{DropReason, SourceKind, VerifyResult, verify_element};
use crate::core::fragment::Citation;
use crate::io::citation_reader::{
    CitationFailure, anchor_language, identifier_occurs_in_code, normalized_snippet_lines,
    snippet_exceeds_span_cap, verify_citation_content_with_options,
    verify_citation_location_with_options,
};
use crate::io::git_repo::GitRepo;

use super::MODE;
use super::PendingRepoSymbol;
use super::claims::{
    build_per_claim_entries, build_strict_entries, parse_raw_claim_array, resolve_from,
};
use super::git::{BlobLookup, GitCache, lookup_blob, resolve_commit};
use super::scan::{
    PendingRelocation, absent_symbol, describe_skipped, relocation_for, resolve_pending_work,
    span_lines,
};
use super::types::{
    CitationClaim, CitationResult, ClaimEntry, ClaimVerification, SymbolOutcome, SymbolResult,
    ValidatedClaim, VerifyCitationsError, VerifyCitationsOptions, VerifyCitationsReport,
    VerifyCitationsSummary,
};

/// Verify a JSON list of citations against commits in `repo_root`.
///
/// `Err` is returned for bad input (unreadable/malformed claims, invalid
/// claim shape, unsafe path, invalid/unresolvable revision) or git runtime
/// failures. Citation failures are returned in the report with exit code `1`.
pub fn run(
    repo_root: &Path,
    options: &VerifyCitationsOptions,
) -> Result<VerifyCitationsReport, VerifyCitationsError> {
    let repo = &GitRepo::for_root(repo_root).map_err(VerifyCitationsError::RepoRootUntracked)?;
    let bytes = fs::read(&options.claims).map_err(|source| VerifyCitationsError::ReadClaims {
        path: options.claims.clone(),
        source,
    })?;
    let mut resolved: BTreeMap<String, String> = BTreeMap::new();
    let (entries, from_commit) = if options.per_claim_errors {
        let raw_claims = parse_raw_claim_array(&bytes, &options.claims)?;
        if let Some(rev) = options.rev.as_deref() {
            let commit = resolve_commit(repo, rev)?;
            resolved.insert(rev.to_owned(), commit);
        }
        let from_commit = resolve_from(repo, options)?;
        let entries = build_per_claim_entries(repo, options, raw_claims, &mut resolved)?;
        (entries, from_commit)
    } else {
        let claims: Vec<CitationClaim> =
            serde_json::from_slice(&bytes).map_err(|err| VerifyCitationsError::ParseClaims {
                path: options.claims.clone(),
                message: err.to_string(),
            })?;
        if claims.is_empty() {
            return Err(VerifyCitationsError::ParseClaims {
                path: options.claims.clone(),
                message: "claims array must not be empty".to_owned(),
            });
        }
        if let Some(rev) = options.rev.as_deref() {
            let commit = resolve_commit(repo, rev)?;
            resolved.insert(rev.to_owned(), commit);
        }
        let from_commit = resolve_from(repo, options)?;
        let entries = build_strict_entries(repo, options, claims, &mut resolved)?;
        (entries, from_commit)
    };

    let mut results = Vec::with_capacity(entries.len());
    let mut cache = GitCache::default();
    let mut pending_symbols: BTreeMap<String, BTreeMap<String, PendingRepoSymbol>> =
        BTreeMap::new();
    let mut pending_relocations: BTreeMap<String, Vec<PendingRelocation>> = BTreeMap::new();

    // Check every cited file locally before starting any repo-wide scan. This
    // collects all unresolved symbols and cross-file relocations for a resolved
    // commit even when claims use different revisions that name the same commit.
    for entry in entries {
        let ValidatedClaim {
            index,
            claim,
            rev,
            commit,
        } = match entry {
            ClaimEntry::Invalid(result) => {
                results.push(result);
                continue;
            }
            ClaimEntry::Valid(validated) => validated,
        };
        let key = (commit.clone(), claim.file.clone());
        if !cache.blobs.contains_key(&key) {
            let lookup = lookup_blob(repo, &commit, &claim.file)?;
            cache.blobs.insert(key.clone(), lookup);
        }
        let lookup = cache
            .blobs
            .get(&key)
            .expect("blob lookup inserted above")
            .clone();
        let verification = match lookup {
            BlobLookup::Missing(detail) => {
                let reason = DropReason::FileMissing;
                ClaimVerification {
                    result: CitationResult {
                        id: Some(claim.id.clone()),
                        index: options.per_claim_errors.then_some(index),
                        rev: Some(rev.clone()),
                        commit: Some(commit.clone()),
                        file: Some(claim.file.clone()),
                        start_line: Some(claim.start_line),
                        end_line: Some(claim.end_line),
                        span_lines: span_lines(claim.start_line, claim.end_line),
                        valid: false,
                        reason: Some(reason.as_str().to_owned()),
                        detail: Some(detail),
                        relocation: None,
                        symbols: None,
                        matched_with: None,
                        search_skipped: None,
                        snippet_over_max_span: false,
                    },
                    pending_symbols: Vec::new(),
                }
            }
            BlobLookup::Blob(content) => verify_blob_claim(
                &claim,
                &rev,
                &commit,
                content.as_ref(),
                options,
                &mut cache,
                index,
            )?,
        };
        let result_index = results.len();
        for symbol_index in verification.pending_symbols {
            let symbol =
                claim.symbols.as_ref().expect("pending symbols exist")[symbol_index].clone();
            let pending = pending_symbols
                .entry(commit.clone())
                .or_default()
                .entry(symbol)
                .or_default();
            pending.cited_files.insert(claim.file.clone());
            pending.positions.push((result_index, symbol_index));
        }
        // The same file is searched for a moved snippet in any case, other
        // files only with `--relocate-across-files`.
        let wants_search = match verification.result.reason.as_deref() {
            Some("rangeInvalid" | "snippetMismatch") => true,
            Some("fileMissing") => options.relocate_across_files,
            _ => false,
        };
        let snippet = claim.snippet.as_deref().unwrap_or_default();
        let over_max_span = wants_search
            && snippet_exceeds_span_cap(&normalized_snippet_lines(snippet), options.max_span);
        let should_relocate =
            options.relocate_across_files && wants_search && !over_max_span && !snippet.is_empty();
        let mut result = verification.result;
        result.snippet_over_max_span = over_max_span;
        results.push(result);
        if should_relocate {
            let citation = Citation {
                file: claim.file.clone(),
                start_line: claim.start_line,
                end_line: claim.end_line,
                snippet: claim.snippet.clone().unwrap_or_default(),
            };
            pending_relocations
                .entry(commit.clone())
                .or_default()
                .push(PendingRelocation::new(
                    result_index,
                    citation,
                    options.max_span,
                    options.ignore_indent,
                    options.relocation_limit,
                ));
        }
    }

    let searches = resolve_pending_work(
        repo,
        options.max_file_bytes,
        from_commit.as_deref(),
        pending_symbols,
        pending_relocations,
        &mut results,
        &mut cache,
    )?;

    let mut summary = VerifyCitationsSummary::default();
    if options.per_claim_errors {
        summary.by_reason.invalid_claim = Some(0);
    }
    for result in &mut results {
        if result.valid
            && result.symbols.as_ref().is_some_and(|symbols| {
                symbols
                    .iter()
                    .any(|symbol| symbol.outcome != SymbolOutcome::InSpan)
            })
        {
            result.valid = false;
            result.reason = Some("symbolMismatch".to_owned());
            result.detail = result.symbols.as_ref().and_then(|symbols| {
                symbols
                    .iter()
                    .find(|symbol| symbol.outcome != SymbolOutcome::InSpan)
                    .map(|symbol| {
                        let location = match (&symbol.file, symbol.line) {
                            (Some(file), Some(line)) => format!(" at {file}:{line}"),
                            (None, Some(line)) => format!(" at line {line}"),
                            _ => String::new(),
                        };
                        let skipped = symbol
                            .search_skipped
                            .map(|skipped| format!(" ({})", describe_skipped(skipped)))
                            .unwrap_or_default();
                        format!(
                            "symbol {:?} is {}{location}{skipped}",
                            symbol.symbol, symbol.outcome
                        )
                    })
            });
        }
        summary.checked += 1;
        if result.valid {
            summary.valid += 1;
        } else {
            summary.failed += 1;
            match result.reason.as_deref() {
                Some("fileMissing") => summary.by_reason.file_missing += 1,
                Some("rangeInvalid") => summary.by_reason.range_invalid += 1,
                Some("spanTooWide") => summary.by_reason.span_too_wide += 1,
                Some("snippetMismatch") => summary.by_reason.snippet_mismatch += 1,
                Some("symbolMismatch") => summary.by_reason.symbol_mismatch += 1,
                Some("invalidClaim") => {
                    let count = summary.by_reason.invalid_claim.get_or_insert(0);
                    *count += 1;
                }
                _ => {}
            }
        }
        if let Some(relocation) = &result.relocation {
            summary.relocated += 1;
            if relocation.ambiguous {
                summary.ambiguous_relocations += 1;
            }
        }
    }

    let exit_code = i32::from(summary.failed > 0);
    Ok(VerifyCitationsReport {
        mode: MODE.to_owned(),
        summary,
        results,
        searches,
        exit_code,
    })
}
pub(super) fn verify_blob_claim(
    claim: &CitationClaim,
    rev: &str,
    commit: &str,
    content: &[u8],
    options: &VerifyCitationsOptions,
    cache: &mut GitCache,
    index: usize,
) -> Result<ClaimVerification, VerifyCitationsError> {
    let citation = Citation {
        file: claim.file.clone(),
        start_line: claim.start_line,
        end_line: claim.end_line,
        snippet: claim.snippet.clone().unwrap_or_default(),
    };
    let exact_check = if claim.snippet.is_some() {
        verify_citation_content_with_options(&citation, content, options.max_span, false)
    } else {
        verify_citation_location_with_options(&citation, content, options.max_span)
    };
    let check = if options.ignore_indent
        && matches!(
            exact_check.failure,
            Some(CitationFailure::SnippetMismatch { .. })
        ) {
        verify_citation_content_with_options(&citation, content, options.max_span, true)
    } else {
        exact_check.clone()
    };
    let matched_with = (options.ignore_indent
        && matches!(
            exact_check.failure,
            Some(CitationFailure::SnippetMismatch { .. })
        )
        && check.failure.is_none())
    .then(|| "ignore_indent".to_owned());
    let location_valid = check.facts.range_valid && check.facts.span_within_cap;
    let symbol_check = if location_valid {
        claim
            .symbols
            .as_ref()
            .map(|symbols| verify_symbols(claim, commit, content, symbols, cache))
    } else {
        None
    };
    let (symbols, pending_symbols) = symbol_check
        .map(|check| (Some(check.results), check.pending))
        .unwrap_or((None, Vec::new()));

    let mut result = CitationResult {
        id: Some(claim.id.clone()),
        index: options.per_claim_errors.then_some(index),
        rev: Some(rev.to_owned()),
        commit: Some(commit.to_owned()),
        file: Some(claim.file.clone()),
        start_line: Some(claim.start_line),
        end_line: Some(claim.end_line),
        span_lines: span_lines(claim.start_line, claim.end_line),
        valid: true,
        reason: None,
        detail: None,
        relocation: None,
        symbols,
        matched_with,
        search_skipped: None,
        snippet_over_max_span: false,
    };
    if let VerifyResult::Dropped(reason) = verify_element(SourceKind::LlmDraft, check.facts) {
        result.valid = false;
        result.reason = Some(reason.as_str().to_owned());
        result.detail = Some(if reason == DropReason::SpanTooWide {
            format!(
                "cited span {}..={} exceeds the configured cap (end_line - start_line = {} > {})",
                claim.start_line,
                claim.end_line,
                claim.end_line.saturating_sub(claim.start_line),
                options.max_span
            )
        } else {
            check
                .failure
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("citation failed: {}", reason.as_str()))
        });
        if claim.snippet.is_some()
            && matches!(
                reason,
                DropReason::RangeInvalid | DropReason::SnippetMismatch
            )
        {
            result.relocation =
                relocation_for(&citation, content, options.max_span, options.ignore_indent);
        }
    }
    Ok(ClaimVerification {
        result,
        pending_symbols,
    })
}

pub(super) struct SymbolCheck {
    results: Vec<SymbolResult>,
    /// Indices into the claim's symbols that need the per-commit repo scan.
    pending: Vec<usize>,
}

pub(super) fn verify_symbols(
    claim: &CitationClaim,
    commit: &str,
    content: &[u8],
    symbols: &[String],
    cache: &mut GitCache,
) -> SymbolCheck {
    let path = Path::new(&claim.file);
    let language = anchor_language(path);
    let code_text = cache.cited_code_text(commit, &claim.file, content);
    let code_lines: Vec<&str> = code_text.split('\n').collect();
    let mut results: Vec<Option<SymbolResult>> = Vec::with_capacity(symbols.len());
    let mut pending: Vec<usize> = Vec::new();
    for (index, symbol) in symbols.iter().enumerate() {
        let matching_lines: Vec<u32> = code_lines
            .iter()
            .enumerate()
            .filter(|(_, line)| {
                line.contains(symbol.as_str()) && identifier_occurs_in_code(line, symbol, language)
            })
            .map(|(line_index, _)| u32::try_from(line_index + 1).unwrap_or(u32::MAX))
            .collect();
        if matching_lines
            .iter()
            .any(|line| *line >= claim.start_line && *line <= claim.end_line)
        {
            results.push(Some(SymbolResult {
                symbol: symbol.clone(),
                outcome: SymbolOutcome::InSpan,
                file: None,
                line: None,
                search_skipped: None,
            }));
            continue;
        }
        if let Some(line) = matching_lines.into_iter().min_by_key(|line| {
            (
                if *line < claim.start_line {
                    claim.start_line - *line
                } else {
                    line.saturating_sub(claim.end_line)
                },
                *line,
            )
        }) {
            results.push(Some(SymbolResult {
                symbol: symbol.clone(),
                outcome: SymbolOutcome::ElsewhereInFile,
                file: None,
                line: Some(line),
                search_skipped: None,
            }));
            continue;
        }
        results.push(Some(absent_symbol(symbol, None)));
        pending.push(index);
    }

    SymbolCheck {
        results: results
            .into_iter()
            .map(|result| result.expect("every symbol result is filled"))
            .collect(),
        pending,
    }
}
