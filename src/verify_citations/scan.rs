use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use crate::core::claim_scan::{
    SearchAnswer, SkipCounts, SkipReason, over_size_limit, scan_skip, search_answer,
};
use crate::core::fragment::Citation;
use crate::io::citation_reader::{
    anchor_language, anchor_text_for_span, citation_spans_in_normalized_lines,
    identifier_occurs_in_code, normalized_content_lines, normalized_snippet_lines,
    relocate_citation_content_with_options,
};
use crate::io::git_repo::GitRepo;

use super::batch::{BatchBlobReader, rename_map_between};
use super::git::{GitCache, TreeEntry, list_tree};
use super::types::{
    CitationRelocation, CitationResult, RelocatedSpan, RepoSearch, SkippedFile, SymbolOutcome,
    SymbolResult, VerifyCitationsError,
};
use super::{MAX_CODE_CACHE_BYTES, MAX_CODE_CACHE_ENTRIES, MAX_SKIPPED_FILES, PendingRepoSymbol};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RelocationFound {
    Rename,
    Search,
}

impl RelocationFound {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Rename => "rename",
            Self::Search => "search",
        }
    }
}

pub(super) struct PendingRelocation {
    pub(super) result_index: usize,
    pub(super) citation: Citation,
    pub(super) snippet_lines: Vec<Vec<u8>>,
    pub(super) max_span: u32,
    pub(super) ignore_indent: bool,
    pub(super) limit: usize,
    pub(super) cross_candidates: Vec<RelocatedSpan>,
    pub(super) cross_total: usize,
    pub(super) found: Option<RelocationFound>,
    pub(super) rename_target: Option<String>,
    /// Files the full search did not read for this snippet.
    pub(super) skipped: SkipCounts,
}

impl PendingRelocation {
    pub(super) fn new(
        result_index: usize,
        citation: Citation,
        max_span: u32,
        ignore_indent: bool,
        limit: usize,
    ) -> Self {
        let snippet_lines = normalized_snippet_lines(&citation.snippet);
        Self {
            result_index,
            citation,
            snippet_lines,
            max_span,
            ignore_indent,
            limit: limit.max(1),
            cross_candidates: Vec::new(),
            cross_total: 0,
            found: None,
            rename_target: None,
            skipped: SkipCounts::default(),
        }
    }

    fn find_spans(&self, file_lines: &[&[u8]]) -> Vec<(u32, u32)> {
        citation_spans_in_normalized_lines(
            file_lines,
            &self.snippet_lines,
            self.max_span,
            self.ignore_indent,
        )
    }

    fn push_matches(&mut self, file: &str, found: RelocationFound, spans: Vec<(u32, u32)>) {
        if spans.is_empty() {
            return;
        }
        if self.found.is_none() {
            self.found = Some(found);
        }
        self.cross_total = self.cross_total.saturating_add(spans.len());
        let found_by = found.as_str().to_owned();
        for (start_line, end_line) in spans {
            if self.cross_candidates.len() >= self.limit {
                break;
            }
            self.cross_candidates.push(RelocatedSpan {
                file: Some(file.to_owned()),
                start_line,
                end_line,
                found_by: Some(found_by.clone()),
            });
        }
    }
}
/// Search each commit once for every pending symbol and snippet, and report
/// what each search left out.
pub(super) fn resolve_pending_work(
    repo: &GitRepo,
    max_file_bytes: u64,
    from_commit: Option<&str>,
    mut pending_symbols: BTreeMap<String, BTreeMap<String, PendingRepoSymbol>>,
    mut pending_relocations: BTreeMap<String, Vec<PendingRelocation>>,
    results: &mut [CitationResult],
    cache: &mut GitCache,
) -> Result<Vec<RepoSearch>, VerifyCitationsError> {
    let mut searches = Vec::new();
    if pending_symbols.is_empty() && pending_relocations.is_empty() {
        return Ok(searches);
    }
    let mut commits: BTreeSet<String> = BTreeSet::new();
    commits.extend(pending_symbols.keys().cloned());
    commits.extend(pending_relocations.keys().cloned());
    let expected_updates: usize = pending_symbols
        .values()
        .flat_map(|symbols| symbols.values())
        .map(|pending| pending.positions.len())
        .sum();
    let mut overwritten_positions = 0usize;
    let mut batch = BatchBlobReader::spawn(repo)?;
    for commit in commits {
        let symbols = pending_symbols.remove(&commit).unwrap_or_default();
        let mut relocations = pending_relocations.remove(&commit).unwrap_or_default();
        if symbols.is_empty() && relocations.is_empty() {
            continue;
        }
        if !cache.trees.contains_key(&commit) {
            cache
                .trees
                .insert(commit.clone(), list_tree(repo, &commit)?);
        }
        let rename_map = if relocations.is_empty() {
            BTreeMap::new()
        } else if let Some(from) = from_commit {
            rename_map_between(repo, from, &commit)?
        } else {
            BTreeMap::new()
        };
        if !rename_map.is_empty() {
            for relocation in &mut relocations {
                relocation.rename_target = rename_map.get(&relocation.citation.file).cloned();
            }
        }

        let GitCache {
            trees,
            code,
            code_bytes,
            cited_binary,
            ..
        } = cache;
        let tree = trees.get(&commit).expect("tree inserted above");
        let entries_by_path: BTreeMap<&str, &TreeEntry> = tree
            .iter()
            .filter(|entry| is_scannable_entry(entry))
            .map(|entry| (entry.path.as_str(), entry))
            .collect();
        // Renames first: search the file git says each cited path became.
        // Group by target so only one target's normalized content is live at a
        // time instead of retaining an unbounded per-commit content cache.
        let mut rename_groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, relocation) in relocations.iter().enumerate() {
            if let Some(target) = &relocation.rename_target
                && target != &relocation.citation.file
            {
                rename_groups.entry(target.clone()).or_default().push(index);
            }
        }
        for (target, indices) in rename_groups {
            let Some(entry) = entries_by_path.get(target.as_str()).copied() else {
                continue;
            };
            // A skipped target is not a match, so the full search below runs
            // and counts it.
            let ScanContent::Read(content) = read_scan_content(&mut batch, entry, max_file_bytes)?
            else {
                continue;
            };
            let file_lines = normalized_content_lines(&content);
            for index in indices {
                let relocation = &mut relocations[index];
                let spans = relocation.find_spans(&file_lines);
                relocation.push_matches(&target, RelocationFound::Rename, spans);
            }
        }

        let mut found_symbols: BTreeMap<String, (String, u32)> = BTreeMap::new();
        let mut remaining_symbols: BTreeSet<String> = symbols.keys().cloned().collect();
        let mut symbol_skips: BTreeMap<String, SkipCounts> = BTreeMap::new();
        let mut skipped_files: Vec<SkippedFile> = Vec::new();
        let needs_scan = relocations
            .iter()
            .any(|relocation| relocation.found != Some(RelocationFound::Rename))
            || !remaining_symbols.is_empty();
        if needs_scan {
            for entry in tree.iter().filter(|entry| is_scannable_entry(entry)) {
                let needs_snippet = relocations.iter().any(|relocation| {
                    relocation.found != Some(RelocationFound::Rename)
                        && relocation.citation.file != entry.path
                });
                let symbol_candidates: Vec<&str> = symbols
                    .iter()
                    .filter_map(|(symbol, pending)| {
                        (remaining_symbols.contains(symbol) && pending.may_hit(entry))
                            .then_some(symbol.as_str())
                    })
                    .collect();
                let needs_symbol = !symbol_candidates.is_empty();
                if !needs_snippet && !needs_symbol {
                    continue;
                }
                // Skipping is decided before the cache is used: a file that
                // another claim cites was read in full, and must not make
                // this search depend on that claim.
                let key = (commit.clone(), entry.path.clone());
                let mut skip = entry
                    .size
                    .and_then(|size| scan_skip(max_file_bytes, size, cited_binary.contains(&key)));
                let cached_code = (needs_symbol && skip.is_none() && entry.size.is_some())
                    .then(|| code.get(&key).cloned())
                    .flatten();
                let mut content_arc: Option<Arc<[u8]>> = None;
                if skip.is_none() && (needs_snippet || cached_code.is_none()) {
                    match read_scan_content(&mut batch, entry, max_file_bytes)? {
                        ScanContent::Read(content) => content_arc = Some(content),
                        ScanContent::Skipped(reason) => skip = Some(reason),
                    }
                }
                if let Some(reason) = skip {
                    for symbol in symbol_candidates {
                        symbol_skips
                            .entry(symbol.to_owned())
                            .or_default()
                            .add(reason);
                    }
                    for relocation in &mut relocations {
                        if relocation.found != Some(RelocationFound::Rename)
                            && relocation.citation.file != entry.path
                        {
                            relocation.skipped.add(reason);
                        }
                    }
                    skipped_files.push(SkippedFile {
                        file: entry.path.clone(),
                        reason,
                        bytes: entry.size,
                    });
                    continue;
                }
                if needs_snippet && let Some(content) = content_arc.as_ref() {
                    let file_lines = normalized_content_lines(content);
                    for relocation in &mut relocations {
                        if relocation.found == Some(RelocationFound::Rename)
                            || relocation.citation.file == entry.path
                        {
                            continue;
                        }
                        let spans = relocation.find_spans(&file_lines);
                        relocation.push_matches(&entry.path, RelocationFound::Search, spans);
                    }
                }
                if needs_symbol {
                    let text: Option<Arc<str>> = if let Some(cached) = cached_code {
                        Some(cached)
                    } else if let Some(content) = content_arc.as_ref() {
                        let text =
                            Arc::<str>::from(lexed_code_text(Path::new(&entry.path), content));
                        if code.len() < MAX_CODE_CACHE_ENTRIES
                            && code_bytes.saturating_add(text.len()) <= MAX_CODE_CACHE_BYTES
                        {
                            *code_bytes += text.len();
                            code.insert(key, Arc::clone(&text));
                        }
                        Some(text)
                    } else {
                        None
                    };
                    if let Some(text) = text {
                        let language = anchor_language(Path::new(&entry.path));
                        for symbol in symbol_candidates {
                            if let Some(line) =
                                first_identifier_line_in_code(&text, language, symbol)
                                && remaining_symbols.remove(symbol)
                            {
                                found_symbols.insert(symbol.to_owned(), (entry.path.clone(), line));
                            }
                        }
                    }
                }
            }
        }

        if needs_scan {
            let skipped = skipped_files.iter().map(|file| file.reason).collect();
            let skipped_files_truncated = skipped_files.len() > MAX_SKIPPED_FILES;
            skipped_files.truncate(MAX_SKIPPED_FILES);
            searches.push(RepoSearch {
                commit: commit.clone(),
                max_file_bytes,
                skipped,
                skipped_files,
                skipped_files_truncated,
            });
        }

        for (symbol, pending) in &symbols {
            let answer = search_answer(
                found_symbols.get(symbol),
                symbol_skips.get(symbol).copied().unwrap_or_default(),
            );
            for (result_index, symbol_index) in &pending.positions {
                let result = results[*result_index]
                    .symbols
                    .as_mut()
                    .expect("pending result has symbols")
                    .get_mut(*symbol_index)
                    .expect("pending symbol index is valid");
                *result = match &answer {
                    SearchAnswer::Found((file, line)) => SymbolResult {
                        symbol: symbol.clone(),
                        outcome: SymbolOutcome::ElsewhereInRepo,
                        file: Some(file.clone()),
                        line: Some(*line),
                        search_skipped: None,
                    },
                    SearchAnswer::Absent => absent_symbol(symbol, None),
                    SearchAnswer::Incomplete(skipped) => absent_symbol(symbol, Some(*skipped)),
                };
                overwritten_positions += 1;
            }
        }
        for relocation in relocations {
            apply_pending_relocation(results, relocation);
        }
    }
    debug_assert_eq!(
        overwritten_positions, expected_updates,
        "every pending symbol placeholder must be resolved"
    );
    Ok(searches)
}

/// One sentence part saying that a search was incomplete, and why.
pub(crate) fn describe_skipped(skipped: SkipCounts) -> String {
    format!(
        "search incomplete: skipped {} too large and {} binary",
        skipped.too_large, skipped.binary
    )
}

pub(super) fn is_scannable_entry(entry: &TreeEntry) -> bool {
    entry.kind == "blob" && matches!(entry.mode.as_str(), "100644" | "100755")
}

pub(super) fn absent_symbol(symbol: &str, search_skipped: Option<SkipCounts>) -> SymbolResult {
    SymbolResult {
        symbol: symbol.to_owned(),
        outcome: SymbolOutcome::Absent,
        file: None,
        line: None,
        search_skipped,
    }
}

/// A file as the repo-wide search sees it.
enum ScanContent {
    Read(Arc<[u8]>),
    Skipped(SkipReason),
}

/// Read one file for a repo-wide search, or say why it is skipped
/// ([`scan_skip`]).
fn read_scan_content(
    batch: &mut BatchBlobReader,
    entry: &TreeEntry,
    limit: u64,
) -> Result<ScanContent, VerifyCitationsError> {
    if entry.size.is_some_and(|size| over_size_limit(limit, size)) {
        return Ok(ScanContent::Skipped(SkipReason::TooLarge));
    }
    let max_bytes = if limit == 0 { u64::MAX } else { limit };
    let Some(content) = batch.read_blob(&entry.object, max_bytes)? else {
        return Ok(ScanContent::Skipped(SkipReason::TooLarge));
    };
    let size = u64::try_from(content.len()).unwrap_or(u64::MAX);
    Ok(match scan_skip(limit, size, content.contains(&0)) {
        Some(reason) => ScanContent::Skipped(reason),
        None => ScanContent::Read(Arc::from(content)),
    })
}

fn apply_pending_relocation(results: &mut [CitationResult], relocation: PendingRelocation) {
    if relocation.skipped.total() > 0 {
        results[relocation.result_index].search_skipped = Some(relocation.skipped);
    }
    if relocation.cross_candidates.is_empty() {
        if let Some(existing) = results[relocation.result_index].relocation.as_mut() {
            existing.total = Some(existing.candidates.len());
        }
        return;
    }
    let result = &mut results[relocation.result_index];
    let mut candidates = result
        .relocation
        .take()
        .map(|existing| existing.candidates)
        .unwrap_or_default();
    let same_file_count = candidates.len();
    let total = same_file_count.saturating_add(relocation.cross_total);
    candidates.extend(relocation.cross_candidates);
    let ambiguous = total > 1;
    let suggested = if total == 1 {
        candidates.first().cloned().filter(|candidate| {
            candidate.found_by.as_deref() == Some(RelocationFound::Rename.as_str())
                || candidate.file.is_none()
        })
    } else {
        None
    };
    result.relocation = Some(CitationRelocation {
        candidates,
        ambiguous,
        suggested,
        total: Some(total),
    });
}
pub(super) fn lexed_code_text(path: &Path, content: &[u8]) -> String {
    let full_text = String::from_utf8_lossy(content);
    let total_lines = source_line_count(content);
    anchor_text_for_span(path, &full_text, 1, total_lines)
}

pub(super) fn first_identifier_line_in_code(
    code_text: &str,
    language: crate::io::citation_reader::AnchorLanguage,
    symbol: &str,
) -> Option<u32> {
    code_text
        .split('\n')
        .enumerate()
        .find(|(_, line)| {
            line.contains(symbol) && identifier_occurs_in_code(line, symbol, language)
        })
        .map(|(index, _)| u32::try_from(index + 1).unwrap_or(u32::MAX))
}

pub(super) fn source_line_count(content: &[u8]) -> u32 {
    if content.is_empty() {
        return 0;
    }
    let count =
        content.split(|byte| *byte == b'\n').count() - usize::from(content.ends_with(b"\n"));
    u32::try_from(count).unwrap_or(u32::MAX)
}

pub(super) fn span_lines(start: u32, end: u32) -> u64 {
    if end >= start {
        u64::from(end) - u64::from(start) + 1
    } else {
        0
    }
}
pub(super) fn relocation_for(
    citation: &Citation,
    content: &[u8],
    max_span: u32,
    ignore_indent: bool,
) -> Option<CitationRelocation> {
    let candidates: Vec<RelocatedSpan> =
        relocate_citation_content_with_options(citation, content, max_span, ignore_indent)
            .into_iter()
            .map(|candidate| RelocatedSpan {
                file: None,
                start_line: candidate.start_line,
                end_line: candidate.end_line,
                found_by: None,
            })
            .collect();
    if candidates.is_empty() {
        return None;
    }
    let ambiguous = candidates.len() > 1;
    let suggested = if ambiguous {
        None
    } else {
        candidates.first().cloned()
    };
    Some(CitationRelocation {
        candidates,
        ambiguous,
        suggested,
        total: None,
    })
}
