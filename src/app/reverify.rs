use super::assemble::{
    FragmentEvidence, KeptElementRecord, ObservedReset, REASON_DEPENDENCY_STALE, StaleCitation,
    VerifyResult,
};
use super::dependencies::{
    anchor_identifier_from_pointer, derive_dependencies, last_pointer_token, parent_pointer,
    schema_property_anchor_identifier, structural_facts_valid, validate_stored_fragment_identity,
};
use super::error::AppError;
use super::payload_types::SchemaIndexEntry;
use super::probe_evidence::parse_exact_status_code;
use super::proposals::{ProposedElement, build_proposed_elements, enum_of};
use super::report::detected_anchor_rules;
use super::task_builders::{TaskPayload, schema_index_from_verified_fragments};
use super::workspace::{ChangedFiles, changed_files_since};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::adapters::{AdapterProperty, CombinedAnchorRules};
use crate::core::citation::DropReason;
use crate::core::dependency::{Dependency, DependencyStatus};
use crate::core::evidence::{ElementKind, Evidence};
use crate::core::fragment::{ApiKeyLocation, Citation, DraftFragment, SecurityDraft, SourceKind};
use crate::io::citation_reader::{
    AnchorRules, AnchorTarget, CitationReader, DependencyOutcome, DependencyStaleReason,
    ElementRequest, ElementResult,
};
use crate::io::pointer::{
    append_token, is_constraint_pointer, request_body_items_depth, response_body_status,
    route_fragment_pointer, unescape_token,
};
use crate::io::store::{Store, StoreError, Task, VerifiedFragment};

/// Per-row outcome of re-verifying stored kept elements against the working
/// tree.
pub(super) struct RowReverifyOutcome {
    pub(super) row: VerifiedFragment,
    pub(super) fragment: DraftFragment,
    pub(super) evidence: FragmentEvidence,
    pub(super) changed: bool,
    /// Kept elements relocated to a new line range in the same file.
    pub(super) relocated: usize,
    pub(super) stale: Vec<StaleCitation>,
}

/// Result of re-verifying every stored fragment row.
pub(super) struct ReverifyReport {
    pub(super) rows: Vec<RowReverifyOutcome>,
    pub(super) verify: VerifyResult,
}

fn proposed_pointer(proposal: &ProposedElement) -> &str {
    match proposal {
        ProposedElement::Gated(request) => &request.pointer,
        ProposedElement::FactsOnly { pointer, .. }
        | ProposedElement::Description { pointer, .. } => pointer,
    }
}

/// Bound and sanitize a source excerpt for requeue/verify payloads.
fn sanitize_excerpt(text: &str) -> String {
    const MAX_EXCERPT_CHARS: usize = 400;
    let mut out = String::new();
    let mut count = 0usize;
    let mut truncated = false;
    for ch in text.chars() {
        if count >= MAX_EXCERPT_CHARS {
            truncated = true;
            break;
        }
        match ch {
            '\n' | '\t' => out.push(ch),
            ch if ch.is_control() => continue,
            ch => out.push(ch),
        }
        count += 1;
    }
    if truncated {
        out.push_str("...");
    }
    out
}

/// What the citation of a single security draft must show.
pub(super) fn security_target_for_draft(security: &SecurityDraft) -> AnchorTarget {
    if security.scheme == "api_key" {
        match security.effective_location() {
            ApiKeyLocation::Cookie => AnchorTarget::api_key_cookie(
                security.cookie_name.as_deref().unwrap_or(&security.name),
            ),
            ApiKeyLocation::Header => {
                AnchorTarget::api_key(security.header_name.as_deref().unwrap_or(&security.name))
            }
            ApiKeyLocation::Query => AnchorTarget::security(),
        }
    } else {
        AnchorTarget::security()
    }
}

/// What the citation of a route's security pointer must show. Handles both
/// single-scheme (`/paths/<op>/security`) and indexed OR alternatives
/// (`/paths/<op>/security/<i>`).
pub(super) fn security_target_for_pointer(
    route: &crate::core::fragment::RouteFragment,
    pointer: &str,
) -> AnchorTarget {
    let all = route.all_security();
    if let Ok(index) = last_pointer_token(pointer).parse::<usize>()
        && let Some(security) = all.get(index)
    {
        return security_target_for_draft(security);
    }
    if all.len() == 1 {
        return security_target_for_draft(all[0]);
    }
    AnchorTarget::security()
}

/// Resolve an SSE contract element target for pointers under
/// `/responses/<status>/x-nasca-sse/...`.
pub(super) fn sse_target_for_pointer(
    route: &crate::core::fragment::RouteFragment,
    pointer: &str,
) -> Option<(ElementKind, AnchorTarget)> {
    let base = route_fragment_pointer(route);
    let responses_base = append_token(&base, "responses");
    let rest = pointer.strip_prefix(&responses_base)?.strip_prefix('/')?;
    let (status_tok, after_status) = rest.split_once('/')?;
    let status = unescape_token(status_tok).ok()?;
    let sse = route.responses.get(&status)?.sse.as_ref()?;
    let sse_rel = after_status.strip_prefix("x-nasca-sse/")?;
    if sse_rel == "heartbeat" {
        let comment = sse.heartbeat.as_ref()?.comment.clone();
        return Some((
            ElementKind::ResponseField,
            AnchorTarget::sse_heartbeat(comment),
        ));
    }
    if sse_rel == "reconnect" {
        return Some((ElementKind::Header, AnchorTarget::sse_reconnect()));
    }
    if let Some(ev_tok) = sse_rel.strip_prefix("events/")
        && !ev_tok.contains('/')
    {
        let ev_name = unescape_token(ev_tok).ok()?;
        if sse.events.iter().any(|ev| ev.name == ev_name) {
            return Some((ElementKind::ResponseField, AnchorTarget::sse_event(ev_name)));
        }
    }
    None
}

/// Rebuild a proposal for a stored kept record that is absent from the
/// current fragment's flattened proposal list (defensive fallback for old or
/// hand-edited rows).
fn fallback_proposal(
    fragment: &DraftFragment,
    metadata: &BTreeMap<String, AdapterProperty>,
    kind: ElementKind,
    pointer: &str,
    citation: Citation,
) -> ProposedElement {
    // Without the draft nobody knows which value, or which schema of a list's
    // entries, the citation has to show, so
    // the target is one that no citation can match.
    let entry = response_body_status(pointer).is_some_and(|(_, depth)| depth > 0)
        || request_body_items_depth(pointer).is_some_and(|depth| depth > 0);
    if entry || is_constraint_pointer(pointer) {
        return ProposedElement::Gated(ElementRequest::new(
            fragment.task_id().to_owned(),
            kind,
            pointer.to_owned(),
            SourceKind::LlmDraft,
            citation,
            AnchorTarget::StatusCode(0),
        ));
    }
    match fragment {
        DraftFragment::Schema(schema) => {
            let identifier = schema_property_anchor_identifier(pointer, &schema.name, metadata)
                .unwrap_or_else(|| anchor_identifier_from_pointer(pointer));
            // A fallback pointer is not in the flattened draft, so there is no
            // proof it was adapter-declared: never grant the deterministic-
            // static exemption here (issue #131).
            ProposedElement::Gated(ElementRequest::new(
                schema.task_id.clone(),
                kind,
                pointer.to_owned(),
                SourceKind::LlmDraft,
                citation,
                AnchorTarget::identifier(identifier),
            ))
        }
        DraftFragment::Route(route) => {
            let source_kind = SourceKind::LlmDraft;
            match kind {
                ElementKind::Operation => ProposedElement::Gated(ElementRequest::new(
                    route.task_id.clone(),
                    kind,
                    pointer.to_owned(),
                    source_kind,
                    citation,
                    AnchorTarget::operation(route.method.as_str(), route.path.as_str()),
                )),
                ElementKind::Param => {
                    let index = last_pointer_token(pointer).parse::<usize>().ok();
                    let target = index
                        .and_then(|index| route.parameters.get(index))
                        .map_or_else(
                            || AnchorTarget::identifier(anchor_identifier_from_pointer(pointer)),
                            |parameter| {
                                AnchorTarget::parameter(&parameter.name, parameter.location)
                            },
                        );
                    ProposedElement::Gated(ElementRequest::new(
                        route.task_id.clone(),
                        kind,
                        pointer.to_owned(),
                        source_kind,
                        citation,
                        target,
                    ))
                }
                ElementKind::RequestField => {
                    let base = route_fragment_pointer(route);
                    if pointer == append_token(&base, "requestBody") {
                        match route
                            .request_body
                            .as_ref()
                            .and_then(|body| body.schema_ref.as_deref())
                        {
                            Some(schema_ref) => ProposedElement::Gated(ElementRequest::new(
                                route.task_id.clone(),
                                kind,
                                pointer.to_owned(),
                                source_kind,
                                citation,
                                AnchorTarget::identifier(schema_ref),
                            )),
                            None => ProposedElement::FactsOnly {
                                kind,
                                pointer: pointer.to_owned(),
                                citation,
                            },
                        }
                    } else {
                        ProposedElement::Gated(ElementRequest::new(
                            route.task_id.clone(),
                            kind,
                            pointer.to_owned(),
                            source_kind,
                            citation,
                            AnchorTarget::identifier(anchor_identifier_from_pointer(pointer)),
                        ))
                    }
                }
                ElementKind::StatusCode => {
                    let status = unescape_token(last_pointer_token(pointer)).unwrap_or_default();
                    match parse_exact_status_code(&status) {
                        Some(code) => ProposedElement::Gated(ElementRequest::new(
                            route.task_id.clone(),
                            kind,
                            pointer.to_owned(),
                            source_kind,
                            citation,
                            AnchorTarget::status_code(code),
                        )),
                        None => ProposedElement::FactsOnly {
                            kind,
                            pointer: pointer.to_owned(),
                            citation,
                        },
                    }
                }
                ElementKind::Header | ElementKind::ResponseField => {
                    let (sse_kind, target) =
                        sse_target_for_pointer(route, pointer).unwrap_or_else(|| {
                            (
                                kind,
                                AnchorTarget::identifier(anchor_identifier_from_pointer(pointer)),
                            )
                        });
                    ProposedElement::Gated(ElementRequest::new(
                        route.task_id.clone(),
                        sse_kind,
                        pointer.to_owned(),
                        source_kind,
                        citation,
                        target,
                    ))
                }
                ElementKind::Security => ProposedElement::Gated(ElementRequest::new(
                    route.task_id.clone(),
                    kind,
                    pointer.to_owned(),
                    source_kind,
                    citation,
                    security_target_for_pointer(route, pointer),
                )),
                ElementKind::Description => ProposedElement::Description {
                    pointer: pointer.to_owned(),
                    parent: parent_pointer(pointer)
                        .map(str::to_owned)
                        .unwrap_or_default(),
                },
            }
        }
    }
}

fn check_proposed_citation(
    reader: &CitationReader,
    rules: &AnchorRules<'_>,
    proposal: &ProposedElement,
    citation: &Citation,
) -> crate::io::citation_reader::CitationCheck {
    match proposal {
        ProposedElement::Gated(request) => {
            let mut request = request.clone();
            request.citation = Some(citation.clone());
            let outcome = reader.verify_element_citation(&request, rules);
            match outcome {
                ElementResult::Kept(kept) => kept.check,
                ElementResult::Dropped(dropped) => dropped.check,
            }
        }
        ProposedElement::FactsOnly { .. } | ProposedElement::Description { .. } => {
            reader.verify_citation(citation, &|_| true)
        }
    }
}

/// Precomputed filesystem/git verification context for one re-verification
/// pass.
///
/// Building this context performs every external `git` subprocess, adapter
/// detection scan, repository canonicalization and file-read setup up front.
/// Both callers (`verify` and `assemble`) build it from a row snapshot before
/// any SQLite transaction, and `assemble` never constructs one while holding
/// the `IMMEDIATE` write lock.
pub(super) struct ReverifyContext {
    pub(super) reader: CitationReader,
    pub(super) rules: CombinedAnchorRules,
    /// Distinct non-empty `verified_commit` values from the snapshot mapped to
    /// their precomputed changed-file sets (`None` disables the optimization
    /// and falls back to full verification).
    pub(super) changed_files: BTreeMap<String, Option<ChangedFiles>>,
}

impl ReverifyContext {
    pub(super) fn new(repo_root: &Path, rows: &[VerifiedFragment]) -> Result<Self, AppError> {
        let reader = CitationReader::new(repo_root)?;
        let rules = detected_anchor_rules(repo_root);
        let mut changed_files = BTreeMap::new();
        for row in rows {
            if row.verified_commit.is_empty() || changed_files.contains_key(&row.verified_commit) {
                continue;
            }
            let changed = changed_files_since(repo_root, &row.verified_commit);
            changed_files.insert(row.verified_commit.clone(), changed);
        }
        Ok(Self {
            reader,
            rules,
            changed_files,
        })
    }
}

/// Outcome of re-checking one kept record's declared dependency set.
struct DependencyReverify {
    /// Dependencies with any relocation applied.
    pub(super) dependencies: Vec<Dependency>,
    /// Whether at least one dependency moved.
    pub(super) relocated: bool,
    /// First dependency that no longer verifies, with its reason and the
    /// current source text at the recorded range.
    pub(super) stale: Option<(Dependency, DependencyStaleReason, Option<String>)>,
}

/// Re-verify every dependency recorded on `record` against the working tree.
///
/// Unchanged dependencies are kept, a uniquely relocated declaration updates
/// its span, and the first stale dependency (changed, removed, ambiguous, or
/// file missing) stops the check and marks the owning element stale with
/// [`REASON_DEPENDENCY_STALE`].
fn reverify_record_dependencies(
    reader: &CitationReader,
    record: &KeptElementRecord,
) -> DependencyReverify {
    let mut dependencies = record.depends_on.clone();
    let mut relocated = false;
    for dependency in &mut dependencies {
        match reader.verify_dependency(dependency) {
            DependencyOutcome::Unchanged => {}
            DependencyOutcome::Relocated(moved) => {
                *dependency = moved;
                relocated = true;
            }
            DependencyOutcome::Stale { reason, current } => {
                let stale = dependency.clone();
                return DependencyReverify {
                    dependencies,
                    relocated,
                    stale: Some((stale, reason, current)),
                };
            }
        }
    }
    DependencyReverify {
        dependencies,
        relocated,
        stale: None,
    }
}

/// Stale record for an element whose own citation verifies but whose declared
/// dependency no longer does (issue #103).
fn dependency_stale_citation(
    task_id: &str,
    target_key: &str,
    record: &KeptElementRecord,
    dependency: &Dependency,
    reason: DependencyStaleReason,
    current: Option<String>,
) -> StaleCitation {
    StaleCitation {
        task_id: task_id.to_owned(),
        target_key: target_key.to_owned(),
        pointer: record.pointer.clone(),
        element_kind: record.element_kind.clone(),
        drop_reason: REASON_DEPENDENCY_STALE.to_owned(),
        citation: dependency.citation(),
        old_snippet: dependency.snippet.as_deref().map(sanitize_excerpt),
        new_snippet: current.map(|text| sanitize_excerpt(&text)),
        dependency: Some(dependency.clone()),
        dependency_reason: Some(reason.as_str().to_owned()),
    }
}

/// Re-verify stored rows using a caller-supplied task lookup and a
/// precomputed [`ReverifyContext`]. Used by both the read-only `verify` path
/// and the `assemble` snapshot path outside the write transaction.
pub(super) fn reverify_rows(
    rows: Vec<VerifiedFragment>,
    get_task: &mut dyn FnMut(&str) -> Result<Option<Task>, StoreError>,
    context: &ReverifyContext,
    schema_index: &[SchemaIndexEntry],
) -> Result<ReverifyReport, AppError> {
    let reader = &context.reader;
    let rules = context.rules.rules();
    let mut outcomes = Vec::with_capacity(rows.len());
    let mut verify = VerifyResult::default();
    for row in rows {
        let fragment: DraftFragment = serde_json::from_str(&row.fragment_json).map_err(|err| {
            AppError::InvalidStoredFragment {
                task_id: row.task_id.clone(),
                reason: format!("fragment_json: {err}"),
            }
        })?;
        let mut evidence: FragmentEvidence =
            serde_json::from_str(&row.evidence_json).map_err(|err| {
                AppError::InvalidStoredFragment {
                    task_id: row.task_id.clone(),
                    reason: format!("evidence_json: {err}"),
                }
            })?;
        validate_stored_fragment_identity(&row, &fragment, &evidence)?;

        // Rows with no recorded verification commit (for example legacy rows
        // migrated from schema v2) are verified in full rather than guessing
        // from `meta.git_commit`.
        // A row is only skippable when every file its claims rest on is
        // unchanged: the cited spans *and* the declared dependencies
        // (issue #103), so a changed type definition or handler cannot hide
        // behind an untouched citation.
        let base = row.verified_commit.clone();
        let mut cited_files: BTreeSet<String> = BTreeSet::new();
        for kept in &evidence.kept {
            if let Some(citation) = &kept.citation {
                cited_files.insert(citation.file.clone());
            }
            for dependency in &kept.depends_on {
                cited_files.insert(dependency.file.clone());
            }
        }
        // A row with unknown-and-empty dependency sets is never skipped: the
        // verified schema index may have changed without touching its cited
        // files, and the re-derivation below must get a chance to run.
        let has_unknown_dependencies = evidence.kept.iter().any(|record| {
            record.depends_on.is_empty() && record.dependency_state() == DependencyStatus::Unknown
        });
        // Issue #131: the shortcut trusts a row only when every kept element
        // is known to have passed the gate at submission time. Legacy records
        // (no `gate_verified`) read as false and are re-verified in full.
        let all_gate_verified = evidence.kept.iter().all(|record| record.gate_verified);
        let untouched = if base.is_empty()
            || cited_files.is_empty()
            || has_unknown_dependencies
            || !all_gate_verified
        {
            false
        } else {
            match context
                .changed_files
                .get(&base)
                .and_then(|changed| changed.as_ref())
            {
                Some(files) => cited_files.iter().all(|file| {
                    !files.changed.contains(file) && files.tracked_in_base.contains(file)
                }),
                None => false,
            }
        };
        if untouched {
            let count = evidence.kept.len();
            verify.checked_elements += count;
            verify.valid_elements += count;
            outcomes.push(RowReverifyOutcome {
                row,
                fragment,
                evidence,
                changed: false,
                relocated: 0,
                stale: Vec::new(),
            });
            continue;
        }

        let task_payload = get_task(&row.task_id)?.and_then(|task| {
            task.payload_json
                .as_deref()
                .and_then(|raw| TaskPayload::from_json(raw).ok())
        });
        // The claimed task payload is authoritative for a schema's source kind
        // (submit refuses a fragment that disagrees with it, issue #131). The
        // stored fragment is only a fallback for rows whose payload is gone.
        let payload_source_kind = task_payload.as_ref().and_then(|payload| match payload {
            TaskPayload::Schema(schema) => Some(schema.source_kind),
            _ => None,
        });
        let source_kind = payload_source_kind.or(match &fragment {
            DraftFragment::Schema(schema) => Some(schema.source_kind),
            DraftFragment::Route(_) => None,
        });
        let metadata = task_payload
            .as_ref()
            .and_then(|payload| match payload {
                TaskPayload::Schema(schema) => Some(schema.source_spans.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let mut enums: BTreeSet<String> = BTreeSet::new();
        let mut by_pointer: BTreeMap<String, ProposedElement> =
            build_proposed_elements(&fragment, source_kind, &metadata)
                .into_iter()
                .inspect(|proposal| enums.extend(enum_of(proposal).map(str::to_owned)))
                .map(|proposal| (proposed_pointer(&proposal).to_owned(), proposal))
                .collect();
        // A dependency set that was unknown and empty at submit time (metadata
        // missing then, or a record written before dependency tracking) is
        // re-derived here now that the verified index is available. Only
        // empty sets are replaced: a partially known set is kept for its
        // recorded evidence (review L8).
        let mut rederived = false;
        if evidence.kept.iter().any(|record| {
            record.depends_on.is_empty() && record.dependency_state() == DependencyStatus::Unknown
        }) {
            let derived = derive_dependencies(&fragment, task_payload.as_ref(), schema_index);
            for record in &mut evidence.kept {
                if !record.depends_on.is_empty()
                    || record.dependency_state() != DependencyStatus::Unknown
                {
                    continue;
                }
                let Some(derived) = derived.get(&record.pointer) else {
                    continue;
                };
                if derived.status == DependencyStatus::Known {
                    record.depends_on = derived.depends_on.clone();
                    record.dependency_status = Some(DependencyStatus::Known);
                    rederived = true;
                }
            }
        }
        let original_kept = evidence.kept.clone();
        let original_count = original_kept.len();
        let mut kept_slots: Vec<Option<KeptElementRecord>> = vec![None; original_count];
        let mut stale_slots: Vec<Option<StaleCitation>> = vec![None; original_count];
        let mut resets = Vec::new();
        let mut relocated_count = 0usize;
        let mut structural_surviving: BTreeSet<String> = BTreeSet::new();
        let invalid_kind = |record: &KeptElementRecord| AppError::InvalidStoredFragment {
            task_id: row.task_id.clone(),
            reason: format!(
                "unknown element kind spelling {:?} at {}",
                record.element_kind, record.pointer
            ),
        };
        for (index, record) in original_kept.iter().enumerate() {
            let kind =
                ElementKind::parse(&record.element_kind).ok_or_else(|| invalid_kind(record))?;
            if kind == ElementKind::Description {
                continue;
            }
            let Some(citation) = record.citation.clone() else {
                stale_slots[index] = Some(StaleCitation {
                    task_id: row.task_id.clone(),
                    target_key: row.target_key.clone(),
                    pointer: record.pointer.clone(),
                    element_kind: record.element_kind.clone(),
                    drop_reason: DropReason::FileMissing.as_str().to_owned(),
                    citation: None,
                    old_snippet: None,
                    new_snippet: None,
                    dependency: None,
                    dependency_reason: None,
                });
                continue;
            };
            let proposal = by_pointer.remove(&record.pointer).unwrap_or_else(|| {
                fallback_proposal(
                    &fragment,
                    &metadata.property_metadata,
                    kind,
                    &record.pointer,
                    citation.clone(),
                )
            });
            let check = check_proposed_citation(reader, &rules, &proposal, &citation);
            // A deterministic-static proposal is trusted without the anchor
            // when its citation is structurally valid, mirroring submit's
            // limited exemption (issue #131). Everything else needs all facts.
            let static_proposal = matches!(
                &proposal,
                ProposedElement::Gated(request)
                    if request.source_kind == SourceKind::DeterministicStatic
            );
            if check.passed() || (static_proposal && structural_facts_valid(check.facts)) {
                let dependencies = reverify_record_dependencies(reader, record);
                if let Some((dependency, reason, current)) = dependencies.stale {
                    stale_slots[index] = Some(dependency_stale_citation(
                        &row.task_id,
                        &row.target_key,
                        record,
                        &dependency,
                        reason,
                        current,
                    ));
                    continue;
                }
                let mut updated = record.clone();
                updated.gate_verified = true;
                if dependencies.relocated {
                    updated.depends_on = dependencies.dependencies;
                }
                kept_slots[index] = Some(updated);
                structural_surviving.insert(record.pointer.clone());
                continue;
            }
            let direct_reason = check.drop_reason().unwrap_or(DropReason::AnchorMismatch);
            let mut passing_candidates = Vec::new();
            if direct_reason != DropReason::FileMissing && direct_reason != DropReason::SpanTooWide
            {
                for candidate in reader.relocate_citation(&citation) {
                    let candidate_check =
                        check_proposed_citation(reader, &rules, &proposal, &candidate);
                    if candidate_check.passed() {
                        passing_candidates.push(candidate);
                    }
                }
            }
            // Relocation is only safe when exactly one other position in the
            // same file passes the full citation gate. Zero candidates is
            // stale; more than one is ambiguous (for example duplicate
            // snippets in sibling declarations) and also fails closed stale
            // rather than guessing.
            let relocated = if passing_candidates.len() == 1 {
                passing_candidates.pop()
            } else {
                None
            };
            if let Some(new_citation) = relocated {
                let dependencies = reverify_record_dependencies(reader, record);
                if let Some((dependency, reason, current)) = dependencies.stale {
                    stale_slots[index] = Some(dependency_stale_citation(
                        &row.task_id,
                        &row.target_key,
                        record,
                        &dependency,
                        reason,
                        current,
                    ));
                    continue;
                }
                let mut updated = record.clone();
                updated.citation = Some(new_citation.clone());
                updated.gate_verified = true;
                if dependencies.relocated {
                    updated.depends_on = dependencies.dependencies;
                }
                relocated_count += 1;
                let previous_evidence = updated.evidence.clone();
                if previous_evidence.starts_with("observed:") {
                    updated.evidence = Evidence::Cited.as_str();
                    resets.push(ObservedReset {
                        task_id: row.task_id.clone(),
                        target_key: row.target_key.clone(),
                        pointer: record.pointer.clone(),
                        element_kind: record.element_kind.clone(),
                        previous_evidence,
                        new_evidence: updated.evidence.clone(),
                        previous_citation: Some(citation),
                        new_citation: Some(new_citation),
                    });
                }
                kept_slots[index] = Some(updated);
                structural_surviving.insert(record.pointer.clone());
            } else {
                stale_slots[index] = Some(StaleCitation {
                    task_id: row.task_id.clone(),
                    target_key: row.target_key.clone(),
                    pointer: record.pointer.clone(),
                    element_kind: record.element_kind.clone(),
                    drop_reason: direct_reason.as_str().to_owned(),
                    citation: Some(citation.clone()),
                    old_snippet: Some(sanitize_excerpt(&citation.snippet)),
                    new_snippet: reader
                        .source_span_text(&citation)
                        .map(|text| sanitize_excerpt(&text)),
                    dependency: None,
                    dependency_reason: None,
                });
            }
        }
        // An `enum` that lost a value goes as a whole.
        let broken: BTreeMap<&str, String> = original_kept
            .iter()
            .zip(&stale_slots)
            .filter_map(|(record, stale)| {
                let parent = parent_pointer(&record.pointer).filter(|own| enums.contains(*own))?;
                Some((parent, stale.as_ref()?.drop_reason.clone()))
            })
            .collect();
        for (index, record) in original_kept.iter().enumerate() {
            let reason =
                parent_pointer(&record.pointer).and_then(|parent| broken.get(parent).cloned());
            if let Some(drop_reason) = reason
                && kept_slots[index].take().is_some()
            {
                structural_surviving.remove(&record.pointer);
                stale_slots[index] = Some(StaleCitation {
                    task_id: row.task_id.clone(),
                    target_key: row.target_key.clone(),
                    pointer: record.pointer.clone(),
                    element_kind: record.element_kind.clone(),
                    drop_reason,
                    citation: record.citation.clone(),
                    old_snippet: None,
                    new_snippet: None,
                    dependency: None,
                    dependency_reason: None,
                });
            }
        }
        for (index, record) in original_kept.iter().enumerate() {
            if record.element_kind != ElementKind::Description.as_str() {
                continue;
            }
            let parent = parent_pointer(&record.pointer).unwrap_or_default();
            if structural_surviving.contains(parent) {
                let mut updated = record.clone();
                updated.gate_verified = true;
                kept_slots[index] = Some(updated);
            } else {
                stale_slots[index] = Some(StaleCitation {
                    task_id: row.task_id.clone(),
                    target_key: row.target_key.clone(),
                    pointer: record.pointer.clone(),
                    element_kind: record.element_kind.clone(),
                    drop_reason: DropReason::AnchorMismatch.as_str().to_owned(),
                    citation: record.citation.clone(),
                    old_snippet: None,
                    new_snippet: None,
                    dependency: None,
                    dependency_reason: None,
                });
            }
        }
        let stale: Vec<StaleCitation> = stale_slots.into_iter().flatten().collect();
        let new_kept: Vec<KeptElementRecord> = kept_slots.into_iter().flatten().collect();
        let changed = rederived || new_kept != evidence.kept;
        if new_kept != evidence.kept {
            evidence.kept = new_kept;
        }
        verify.checked_elements += original_count;
        verify.valid_elements += evidence.kept.len();
        verify.stale.extend(stale.iter().cloned());
        verify.observed_resets.extend(resets.iter().cloned());
        if !stale.is_empty() {
            verify.requeued_tasks.push(row.task_id.clone());
            verify
                .requeue_task_ids
                .push(format!("requeue:{}", row.target_key));
        }
        outcomes.push(RowReverifyOutcome {
            row,
            fragment,
            evidence,
            changed,
            relocated: relocated_count,
            stale,
        });
    }
    Ok(ReverifyReport {
        rows: outcomes,
        verify,
    })
}

/// Re-verify every stored row against the working tree (read-only snapshot).
pub(super) fn reverify_stored_rows(
    store: &Store,
    repo_root: &Path,
) -> Result<ReverifyReport, AppError> {
    let rows = store.list_verified_fragments()?;
    let schema_index = schema_index_from_verified_fragments(&rows);
    let context = ReverifyContext::new(repo_root, &rows)?;
    reverify_rows(
        rows,
        &mut |task_id| store.get_task(task_id),
        &context,
        &schema_index,
    )
}
