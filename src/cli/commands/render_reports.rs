use super::error::CliError;
use super::handlers::{policy_cli_error, write_stdout};
use super::render_workflow::completeness_lines;
use crate::app::{
    CheckResult, CheckStatus, ProbeAppResult, ProbePlanResult, RegisterRouteResult, Report,
    VerifyResult,
};
use crate::core::probe::NegativeVerdict;
use crate::doctor::DoctorReport;
use crate::io::probe_runner::NegativeSummary;
use crate::policy::{Baseline, PolicyConfig, PolicyReport};
use std::path::Path;

pub(super) fn print_claims_citations_human(
    report: &crate::citations::ClaimsCitationsReport,
) -> Result<(), CliError> {
    let mut out = String::new();
    out.push_str(&format!(
        "citations --claims (no workspace): {} checked, {} direct, {} nearby, {} not comparable, {} not found, {} unchanged, {} filtered\n",
        report.summary.checked,
        report.summary.direct,
        report.summary.nearby,
        report.summary.not_comparable,
        report.summary.not_found,
        report.summary.unchanged,
        report.summary.filtered
    ));
    for result in &report.results {
        let id = escape_human_id(&result.id);
        out.push_str(&format!(
            "  {id} {}:{}-{}: {}",
            escape_human_id(&result.file),
            result.start_line,
            result.end_line,
            result.status
        ));
        if let Some(reason) = &result.reason {
            out.push_str(&format!(" ({reason})"));
        }
        if let Some(renamed_to) = &result.renamed_to {
            out.push_str(&format!(" -> {}", escape_human_id(renamed_to)));
        }
        if !result.changed_lines.is_empty() {
            let lines: Vec<String> = result.changed_lines.iter().map(u32::to_string).collect();
            out.push_str(&format!(" changed lines: {}", lines.join(",")));
        }
        if let Some(detail) = &result.detail {
            out.push_str(&format!(" - {}", escape_human_id(detail)));
        }
        out.push('\n');
    }
    for note in &report.notes {
        out.push_str(&format!("note: {note}\n"));
    }
    write_stdout(&out)
}

pub(super) fn print_verify_citations_human(
    report: &crate::verify_citations::VerifyCitationsReport,
) -> Result<(), CliError> {
    let mut out = String::new();
    out.push_str("verify-citations (no workspace)\n");
    out.push_str(&format!(
        "checked citations: {}\nvalid: {}\nfailed: {}\n",
        report.summary.checked, report.summary.valid, report.summary.failed
    ));
    for result in &report.results {
        let index_prefix = result
            .index
            .map(|index| format!("[{index}] "))
            .unwrap_or_default();
        if result.reason.as_deref() == Some("invalidClaim") {
            let label = match (&result.id, result.index) {
                (Some(id), _) => format!("{index_prefix}{}", escape_human_id(id)),
                (None, Some(index)) => format!("[{index}]"),
                (None, None) => "claim".to_owned(),
            };
            out.push_str(&format!("  {label}: invalidClaim"));
            if let Some(detail) = &result.detail {
                out.push_str(&format!(" - {}", escape_human_id(detail)));
            }
            out.push('\n');
            continue;
        }
        let range = match (result.start_line, result.end_line) {
            (Some(start), Some(end)) => format_line_range(start, end),
            _ => "?".to_owned(),
        };
        let commit = result
            .commit
            .as_deref()
            .map(|commit| commit.get(..commit.len().min(7)).unwrap_or(commit))
            .unwrap_or("?");
        let id = result
            .id
            .as_deref()
            .map(escape_human_id)
            .unwrap_or_else(|| "?".to_owned());
        let file = result
            .file
            .as_deref()
            .map(escape_human_id)
            .unwrap_or_else(|| "?".to_owned());
        let rev = result.rev.as_deref().unwrap_or("?");
        if result.valid {
            out.push_str(&format!(
                "  {index_prefix}{id} {file}:{range} @ {rev} ({commit}): valid"
            ));
            if let Some(matched_with) = &result.matched_with {
                out.push_str(&format!(" (matched_with {matched_with})"));
            }
            out.push('\n');
            print_symbol_results(&mut out, &result.symbols);
            continue;
        }
        out.push_str(&format!(
            "  {index_prefix}{id} {file}:{range} @ {rev} ({commit}): {}",
            result.reason.as_deref().unwrap_or("failed")
        ));
        if let Some(detail) = &result.detail {
            out.push_str(&format!(" - {detail}"));
        }
        out.push('\n');
        if let Some(relocation) = &result.relocation {
            let has_cross = relocation
                .candidates
                .iter()
                .any(|span| span.file.is_some() || span.found_by.is_some());
            if !has_cross && relocation.total.is_none() {
                let spans: Vec<String> = relocation
                    .candidates
                    .iter()
                    .map(|span| format_line_range(span.start_line, span.end_line))
                    .collect();
                let status = if relocation.ambiguous {
                    "ambiguous"
                } else {
                    "unique"
                };
                out.push_str(&format!(
                    "    relocation candidates ({status}, nearest first): {}\n",
                    spans.join(", ")
                ));
            } else {
                let spans: Vec<String> = relocation
                    .candidates
                    .iter()
                    .map(format_relocation_candidate)
                    .collect();
                let status = if relocation.ambiguous {
                    "ambiguous"
                } else {
                    "unique"
                };
                let total = match relocation.total {
                    Some(total) if total > relocation.candidates.len() => {
                        format!(", showing {} of {total}", relocation.candidates.len())
                    }
                    Some(total) => format!(", total {total}"),
                    None => String::new(),
                };
                out.push_str(&format!(
                    "    relocation candidates ({status}{total}): {}\n",
                    spans.join(", ")
                ));
            }
            if let Some(suggested) = &relocation.suggested {
                out.push_str(&format!(
                    "    suggested: {}\n",
                    format_relocation_candidate(suggested)
                ));
            }
        }
        if result.snippet_over_max_span {
            out.push_str(
                "    snippet not searched for: it is longer than --max-span allows (0 removes the cap)\n",
            );
        }
        if let Some(skipped) = result.search_skipped {
            out.push_str(&format!(
                "    snippet {}\n",
                crate::verify_citations::describe_skipped(skipped)
            ));
        }
        print_symbol_results(&mut out, &result.symbols);
    }
    for search in &report.searches {
        if search.skipped.total() == 0 {
            continue;
        }
        let limit = match search.max_file_bytes {
            0 => "no size limit".to_owned(),
            limit => format!("limit {limit} bytes"),
        };
        out.push_str(&format!(
            "search at {} skipped {} file(s) ({limit}): {} too large, {} binary\n",
            crate::verify_citations::short_commit(&search.commit),
            search.skipped.total(),
            search.skipped.too_large,
            search.skipped.binary
        ));
        for file in &search.skipped_files {
            out.push_str(&format!(
                "  {}: {}",
                escape_human_id(&file.file),
                file.reason.as_str()
            ));
            if let Some(bytes) = file.bytes {
                out.push_str(&format!(" ({bytes} bytes)"));
            }
            out.push('\n');
        }
        if search.skipped_files_truncated {
            out.push_str(&format!(
                "  ... and {} more\n",
                search.skipped.total() - search.skipped_files.len()
            ));
        }
    }
    let label = if report.exit_code == 0 {
        "pass"
    } else {
        "fail"
    };
    out.push_str(&format!("result: {label} (exit {})\n", report.exit_code));
    write_stdout(&out)
}

fn format_relocation_candidate(span: &crate::verify_citations::RelocatedSpan) -> String {
    let range = format_line_range(span.start_line, span.end_line);
    match (&span.file, &span.found_by) {
        (Some(file), Some(found_by)) => {
            format!("{}:{range} ({found_by})", escape_human_id(file))
        }
        (Some(file), None) => format!("{}:{range}", escape_human_id(file)),
        (None, Some(found_by)) => format!("{range} ({found_by})"),
        (None, None) => range,
    }
}

fn print_symbol_results(
    out: &mut String,
    symbols: &Option<Vec<crate::verify_citations::SymbolResult>>,
) {
    for symbol in symbols.iter().flatten() {
        out.push_str(&format!(
            "    symbol {}: {}",
            escape_human_id(&symbol.symbol),
            symbol.outcome
        ));
        match (&symbol.file, symbol.line) {
            (Some(file), Some(line)) => {
                out.push_str(&format!(" at {}:{line}", escape_human_id(file)));
            }
            (None, Some(line)) => out.push_str(&format!(" at line {line}")),
            _ => {}
        }
        if let Some(skipped) = symbol.search_skipped {
            out.push_str(&format!(
                " ({})",
                crate::verify_citations::describe_skipped(skipped)
            ));
        }
        out.push('\n');
    }
}

fn format_line_range(start: u32, end: u32) -> String {
    if start == end {
        start.to_string()
    } else {
        format!("{start}-{end}")
    }
}

/// Escape control characters in opaque claim ids for human output so a
/// newline or escape sequence cannot break or spoof report lines. JSON output
/// keeps the original id byte-for-byte.
fn escape_human_id(id: &str) -> String {
    use std::fmt::Write as _;

    let mut out = String::with_capacity(id.len());
    for ch in id.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') => {
                let _ = write!(out, "\\u{{{:x}}}", ch as u32);
            }
            ch => out.push(ch),
        }
    }
    out
}

pub(super) fn print_verify_human(result: &VerifyResult) -> Result<(), CliError> {
    let mut out = format!(
        "checked elements: {}\nvalid elements: {}\nstale citations: {}\n",
        result.checked_elements,
        result.valid_elements,
        result.stale.len()
    );
    for stale in &result.stale {
        out.push_str(&format!(
            "  {} {} {}: {}\n",
            stale.task_id, stale.element_kind, stale.pointer, stale.drop_reason
        ));
    }
    out.push_str(&format!(
        "observed resets: {}\n",
        result.observed_resets.len()
    ));
    for reset in &result.observed_resets {
        out.push_str(&format!(
            "  {} {}: {} -> {}\n",
            reset.task_id, reset.pointer, reset.previous_evidence, reset.new_evidence
        ));
    }
    out.push_str(&format!(
        "requeued tasks: {}\nrequeue tasks: {}\n",
        result.requeued_tasks.join(", "),
        result.requeue_task_ids.join(", ")
    ));
    out.push_str(&completeness_lines(&result.completeness));
    write_stdout(&out)
}

pub(super) fn print_check_human(result: &CheckResult) -> Result<(), CliError> {
    let mut out = String::new();
    if let Some(version) = &result.version {
        out.push_str(&format!("vimanam: {version}\n"));
    }
    match &result.status {
        CheckStatus::Ready => out.push_str("status: ready\n"),
        CheckStatus::Degraded { reason } => {
            out.push_str(&format!("status: degraded\nwarning: {reason}\n"));
        }
    }
    out.push_str(&format!("spec: {}\n", result.spec_path.display()));
    if let Some(file_sha256) = &result.file_sha256 {
        out.push_str(&format!("file sha256: {file_sha256}\n"));
    }
    out.push_str(&format!("findings: {}\n", result.findings.len()));
    let mut by_kind: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for finding in &result.findings {
        *by_kind.entry(finding.kind.as_str()).or_default() += 1;
    }
    for (kind, count) in &by_kind {
        out.push_str(&format!("  {kind}: {count}\n"));
    }
    out.push_str(&format!(
        "requeues enqueued: {}\n",
        result.requeues_enqueued
    ));
    write_stdout(&out)
}

pub(super) fn print_register_route_human(result: &RegisterRouteResult) -> Result<(), CliError> {
    write_stdout(&format!(
        "registered route: {} {}\n  task: {}\n  transport: {}\n  discovery source: {}\n  status: {}\n  citation: {}:{}-{}\n",
        result.method.as_str(),
        result.path,
        result.task_id,
        result.transport.as_str(),
        result.discovery_source.as_str(),
        result.status.as_str(),
        result.operation_citation.file,
        result.operation_citation.start_line,
        result.operation_citation.end_line,
    ))
}

pub(super) fn print_probe_plan_human(result: &ProbePlanResult) -> Result<(), CliError> {
    let mut out = format!(
        "probe plan: {}\nbase url: {}\nsteps: {} (ready: {}, commented: {})\nauth: {}\n",
        result.path.display(),
        result.base_url,
        result.steps,
        result.ready_steps,
        result.commented_steps,
        if result.auth_configured { "yes" } else { "no" },
    );
    if result.negative_steps > 0 {
        out.push_str(&format!("negative steps: {}\n", result.negative_steps));
    }
    if result.overwritten {
        out.push_str("overwritten: yes\n");
    }
    write_stdout(&out)
}

pub(super) fn print_probe_human(result: &ProbeAppResult) -> Result<(), CliError> {
    let mut out = format!(
        "probe run: {}\nbase url: {}\nsteps: {}\n",
        result.probe_run_id,
        result.base_url,
        result.steps.len(),
    );
    for step in &result.steps {
        let status = match (step.status, &step.error) {
            (_, Some(error)) => format!("error: {error}"),
            (Some(status), None) => format!("status {status}"),
            (None, None) => "no response".to_owned(),
        };
        let matched = match &step.negative {
            Some(negative) => negative_result(negative),
            None if step.status_matched => "matched".to_owned(),
            None => "unmatched".to_owned(),
        };
        out.push_str(&format!(
            "  - {}: {} {} -> {} ({matched})\n",
            step.name, step.method, step.path_template, status,
        ));
    }
    out.push_str(&format!(
        "confirmed: {}\nmismatched: {}\nskipped: {}\nupdates: applied={} skipped={}\nrequeues enqueued: {}\n",
        result.confirmed,
        result.mismatched,
        result.skipped,
        result.updates_applied,
        result.updates_skipped,
        result.requeues_enqueued,
    ));
    if !result.ambiguous_steps.is_empty() {
        out.push_str(&format!(
            "several stored routes have the path of a step, so none was confirmed: {}\n",
            result.ambiguous_steps.join(", ")
        ));
    }
    if let Some(counts) = &result.negative {
        out.push_str(&format!(
            "negative steps: passed={} failed={} blocked={} unanswered={}\n",
            counts.passed, counts.failed, counts.blocked, counts.unanswered
        ));
    }
    if let Some(captured) = result.captured_examples {
        out.push_str(&format!(
            "captured examples: {captured}, unfiltered, in .nasca/state.db\n"
        ));
    }
    write_stdout(&out)
}

/// What a negative step showed, with the broken rule.
fn negative_result(negative: &NegativeSummary) -> String {
    let spec = &negative.spec;
    match negative.verdict {
        Some(NegativeVerdict::Rejected) => format!("refused, breaks {spec}"),
        Some(NegativeVerdict::Accepted) => format!("FAILED: accepted input that breaks {spec}"),
        Some(NegativeVerdict::ServerError) => {
            format!("FAILED: server error on input that breaks {spec}")
        }
        Some(NegativeVerdict::Unexpected) => {
            format!("FAILED: not an expected refusal of input that breaks {spec}")
        }
        Some(NegativeVerdict::Blocked) => {
            format!("blocked before the input was judged, breaks {spec}")
        }
        None => format!("unanswered, breaks {spec}"),
    }
}

fn format_breakdown(breakdown: &std::collections::BTreeMap<String, usize>) -> String {
    if breakdown.is_empty() {
        return "(none)".to_owned();
    }
    breakdown
        .iter()
        .map(|(key, count)| format!("{key}={count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn print_policy_human(
    report: &PolicyReport,
    policy_path: &Path,
) -> Result<(), CliError> {
    let mut out = format!("policy: {}\n", policy_path.display());
    match &report.baseline {
        Some(baseline) => {
            let commit = if baseline.commit.is_empty() {
                "(none)"
            } else {
                baseline.commit.as_str()
            };
            out.push_str(&format!(
                "baseline: commit {commit} at {}\n",
                baseline.generated_at
            ));
        }
        None => out.push_str("baseline: (none)\n"),
    }
    out.push_str(&format!(
        "status: {}\nviolations: {}\n",
        if report.passed { "pass" } else { "fail" },
        report.violations.len(),
    ));
    for violation in &report.violations {
        out.push_str(&format!(
            "  - {} [{}]: {}\n",
            violation.rule, violation.source, violation.message
        ));
    }
    out.push_str(&format!("current: {}\n", report.current.summary_line()));
    write_stdout(&out)
}

pub(super) fn print_policy_show_human(
    policy: &PolicyConfig,
    policy_path: &Path,
) -> Result<(), CliError> {
    let rendered = policy.to_toml().map_err(policy_cli_error)?;
    write_stdout(&format!("policy: {}\n{rendered}", policy_path.display()))
}

pub(super) fn print_policy_baseline_human(
    baseline: &Baseline,
    path: &Path,
) -> Result<(), CliError> {
    let commit = if baseline.commit.is_empty() {
        "(none)"
    } else {
        baseline.commit.as_str()
    };
    write_stdout(&format!(
        "baseline written: {}\ncommit: {commit}\ngenerated at: {}\nnasca version: {}\nmetrics: {}\n",
        path.display(),
        baseline.generated_at,
        baseline.nasca_version,
        baseline.metrics.summary_line(),
    ))
}

pub(super) fn print_report_human(report: &Report) -> Result<(), CliError> {
    let schemas = &report.schema_coverage;
    let coverage = &report.route_coverage;
    let drops = &report.drop_rate;
    let evidence = &report.evidence_mix;
    let hygiene = &report.hygiene;
    let probes = &report.probes;
    let mut out = format!(
        "schemas: total={} done={} pending={} claimed={} excluded={} reachable={} parked={}\n",
        schemas.total,
        schemas.done,
        schemas.pending,
        schemas.claimed,
        schemas.excluded,
        schemas.reachable,
        schemas.parked,
    );
    out.push_str(&format!(
        "  excluded reasons: {}\n",
        format_breakdown(&schemas.excluded_reasons)
    ));
    out.push_str(&format!(
        "route coverage: total={} done={} pending={} claimed={} excluded={} unaccounted={}\n",
        coverage.total,
        coverage.done,
        coverage.pending,
        coverage.claimed,
        coverage.excluded,
        coverage.unaccounted,
    ));
    out.push_str(&format!(
        "  excluded reasons: {}\n",
        format_breakdown(&coverage.excluded_reasons)
    ));
    out.push_str(&format!(
        "drop rate: dropped={} kept={} proposed={} ({} bp)\n",
        drops.dropped, drops.kept, drops.proposed, drops.rate.basis_points,
    ));
    out.push_str(&format!(
        "  by element kind: {}\n",
        format_breakdown(&drops.by_element_kind)
    ));
    out.push_str(&format!(
        "  by drop reason: {}\n",
        format_breakdown(&drops.by_drop_reason)
    ));
    out.push_str(&format!(
        "evidence mix: total={} static={} cited={} inferred={} observed={}\n",
        evidence.total, evidence.static_count, evidence.cited, evidence.inferred, evidence.observed,
    ));
    let dependencies = &report.dependencies;
    out.push_str(&format!(
        "dependencies: elements={} with={} none={} unknown={} partial={} total={}\n",
        dependencies.elements,
        dependencies.with_dependencies,
        dependencies.without_dependencies,
        dependencies.unknown,
        dependencies.partial,
        dependencies.total,
    ));
    out.push_str(&format!(
        "  by kind: {}\n",
        format_breakdown(&dependencies.by_kind)
    ));
    out.push_str(&format!(
        "hygiene: requeue={} pending={} claimed={} done={} excluded={} findings={}\n",
        hygiene.requeue_tasks,
        hygiene.pending,
        hygiene.claimed,
        hygiene.done,
        hygiene.excluded,
        hygiene.hygiene_findings,
    ));
    out.push_str(&format!(
        "  by reason: {}\n",
        format_breakdown(&hygiene.by_reason)
    ));
    out.push_str(&format!(
        "  by hygiene finding: {}\n",
        format_breakdown(&hygiene.by_hygiene_finding)
    ));
    let mismatches = &report.type_mismatches;
    out.push_str(&format!("type mismatches: total={}\n", mismatches.total,));
    out.push_str(&format!(
        "  by schema: {}\n",
        format_breakdown(&mismatches.by_schema)
    ));
    out.push_str(&format!(
        "  by kind: {}\n",
        format_breakdown(&mismatches.by_kind)
    ));
    let semantic = &report.semantic_findings;
    out.push_str(&format!("semantic findings: total={}\n", semantic.total));
    out.push_str(&format!(
        "  by kind: {}\n",
        format_breakdown(&semantic.by_kind)
    ));
    out.push_str(&format!(
        "  by task: {}\n",
        format_breakdown(&semantic.by_task)
    ));
    let completeness = &report.completeness;
    out.push_str(&format!(
        "completeness: rows={} known={} absent={} unknown={} not_applicable={} documented={}/{} ({} bp)\n",
        completeness.rows.len(),
        completeness.totals.known,
        completeness.totals.absent,
        completeness.totals.unknown,
        completeness.totals.not_applicable,
        completeness.totals.known,
        completeness.totals.denominator,
        completeness.totals.documented_basis_points,
    ));
    out.push_str(&format!(
        "  by status: {}\n",
        format_breakdown(&completeness.by_status)
    ));
    out.push_str(&format!(
        "  by grade: {}\n",
        format_breakdown(&completeness.totals.by_grade)
    ));
    out.push_str(&format!(
        "  by reason: {}\n",
        format_breakdown(&completeness.totals.by_reason)
    ));
    out.push_str("  by capability:\n");
    for (capability, tally) in &completeness.by_capability {
        out.push_str(&format!(
            "    {capability}: known={} absent={} unknown={} n/a={} ({} bp) grades: {}\n",
            tally.known,
            tally.absent,
            tally.unknown,
            tally.not_applicable,
            tally.documented_basis_points,
            format_breakdown(&tally.by_grade),
        ));
    }
    out.push_str(&format!(
        "probes: runs={} finished={} unfinished={}\n",
        probes.runs, probes.finished, probes.unfinished,
    ));
    for entry in &probes.entries {
        if let Some(summary) = &entry.summary {
            let id = entry.id.map_or_else(|| "-".to_owned(), |id| id.to_string());
            out.push_str(&format!("  probe {id} {}: {summary}\n", entry.base_url));
        }
    }
    write_stdout(&out)
}

pub(super) fn print_doctor_human(report: &DoctorReport) -> Result<(), CliError> {
    let mut out = String::new();
    for check in &report.checks {
        out.push_str(&format!(
            "[{:<4}] {}: {}\n",
            check.status.as_str(),
            check.id,
            check.message
        ));
        if let Some(hint) = &check.hint {
            out.push_str(&format!("       hint: {hint}\n"));
        }
    }
    out.push_str(&format!(
        "summary: {} ok, {} warn, {} fail\n",
        report.summary.ok, report.summary.warn, report.summary.fail
    ));
    write_stdout(&out)
}
