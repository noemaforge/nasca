use super::error::{CliError, InitResult};
use super::handlers::write_stdout;
use crate::app::GitExcludeStatus;
use crate::completeness::CompletenessSummary;
use crate::io::store::TaskKind;

pub(super) fn print_init_human(result: &InitResult) -> Result<(), CliError> {
    let adapters = if result.adapters.is_empty() {
        "(none)".to_owned()
    } else {
        result.adapters.join(", ")
    };
    let commit = if result.git_commit.is_empty() {
        "(none)"
    } else {
        result.git_commit.as_str()
    };
    let git_exclude = match &result.git_exclude {
        GitExcludeStatus::Added { path } => format!("added .nasca/ to {}", path.display()),
        GitExcludeStatus::AlreadyIgnored => ".nasca/ already ignored".to_owned(),
        GitExcludeStatus::NotGitRepo => "(not a git repository)".to_owned(),
        GitExcludeStatus::GitNotFound => {
            "(git not found in an absolute PATH directory; nothing written)".to_owned()
        }
        GitExcludeStatus::Failed { reason } => {
            eprintln!(
                "nasca: warning: could not add .nasca/ to the git exclude file ({reason}); \
                 add `.nasca/` to .gitignore so the state database is not committed"
            );
            "(failed; see warning)".to_owned()
        }
    };
    let mut out = format!(
        "initialized workspace at {}\n  database: {}\n  git commit: {commit}\n",
        result.repo_root.display(),
        result.workspace_path.display(),
    );
    match &result.git_location {
        crate::io::git_repo::GitLocation::Subdirectory { top_level, prefix } => {
            out.push_str(&format!(
                "  git repository: {} (tracked subdirectory {prefix})\n",
                top_level.display()
            ));
        }
        location => {
            if let Some(warning) = location.untracked_warning(&result.repo_root) {
                eprintln!("nasca: warning: {warning}");
                out.push_str(
                    "  git repository: (the enclosing repository does not track this root; no commit pinned)\n",
                );
            }
        }
    }
    if result.drifted {
        let previous = result.previous_commit.as_deref().unwrap_or("(none)");
        if result.repinned {
            out.push_str(&format!(
                "  drift: pinned {previous}, HEAD {} (re-pinned)\n",
                result.current_commit
            ));
        } else {
            out.push_str(&format!(
                "  drift: pinned {previous}, HEAD {} (keeping pinned commit; pass --repin to accept)\n",
                result.current_commit
            ));
            eprintln!(
                "nasca: warning: workspace is pinned at {previous} but HEAD is {}; \
                 keeping the old pin (run nasca init --repin to accept the new commit)",
                result.current_commit
            );
        }
    }
    out.push_str(&format!(
        "  adapters: {adapters}\n  created at: {}\n  git exclude: {git_exclude}\n",
        result.created_at,
    ));
    out.push_str("\nnext: nasca discover\n");
    write_stdout(&out)
}

pub(super) fn print_discover_human(summary: &crate::app::DiscoverSummary) -> Result<(), CliError> {
    let adapters = if summary.adapters_used.is_empty() {
        "(none)".to_owned()
    } else {
        summary.adapters_used.join(", ")
    };
    let mut out = format!(
        "adapters: {adapters}\nschemas enqueued: {}\nroutes enqueued: {}\nexclusions: {}\n",
        summary.schemas_enqueued, summary.routes_enqueued, summary.exclusions,
    );
    if !summary.exclusions_by_reason.is_empty() {
        let reasons: Vec<String> = summary
            .exclusions_by_reason
            .iter()
            .map(|(reason, count)| format!("{reason}={count}"))
            .collect();
        out.push_str(&format!("exclusions by reason: {}\n", reasons.join(", ")));
    }
    if summary.title.is_some() || summary.version.is_some() {
        out.push_str(&format!(
            "app metadata seed: title={} version={}\n",
            summary.title.as_deref().unwrap_or("(none)"),
            summary.version.as_deref().unwrap_or("(none)"),
        ));
    }
    out.push_str(&format!(
        "schemas: discovered={} reachable={} parked={} (mode {})\n",
        summary.schemas_discovered,
        summary.schemas_reachable,
        summary.schemas_parked,
        summary.schema_selection.as_str(),
    ));
    if summary.schema_fallback_all {
        out.push_str(
            "warning: unknown handler schema seeds; keeping all discovered schemas reachable\n",
        );
    }
    if !summary.unknown_seed_routes.is_empty() {
        out.push_str(&format!(
            "unknown seed routes: {}\n",
            summary.unknown_seed_routes.join(", ")
        ));
    }
    out.push_str(&format!("tasks total: {}\n", summary.tasks_total));
    if summary.schemas_enqueued > 0 {
        out.push_str("\nnext: nasca next --kind schema --batch 1\n");
    } else if summary.routes_enqueued > 0 {
        out.push_str("\nnext: nasca next --kind route --batch 1\n");
    } else {
        out.push_str(
            "\nnext: no tasks enqueued; if routes are missing, register them with \
             `nasca register-route` (https://vimanam.dev/nasca/adapters/)\n",
        );
    }
    out.push_str(
        "connect your agent: nasca mcp --repo . \
         (https://vimanam.dev/nasca/setup-guides/)\n",
    );
    write_stdout(&out)
}

pub(super) fn print_refresh_human(summary: &crate::app::RefreshSummary) -> Result<(), CliError> {
    let mut out = String::new();
    if summary.dry_run {
        out.push_str("(dry run: no workspace changes)\n");
    }
    let rows = [
        ("Files changed", summary.changed_files.len()),
        ("New routes", summary.new_routes.len()),
        ("Removed routes", summary.removed_routes.len()),
        ("New schemas", summary.new_schemas.len()),
        ("Removed schemas", summary.removed_schemas.len()),
        ("Changed schemas", summary.changed_schemas.len()),
        ("Invalidated citations", summary.invalidated_citations),
        ("Relocated citations", summary.relocated_citations),
        (
            "Unaffected operations reused",
            summary.unaffected_operations,
        ),
        ("Tasks requiring agent review", summary.tasks_requeued.len()),
    ];
    for (label, count) in rows {
        out.push_str(&format!("{label:<30}{count:>6}\n"));
    }
    if !summary.tasks_skipped_claimed.is_empty() {
        out.push_str(&format!(
            "skipped (active lease): {}\n",
            summary.tasks_skipped_claimed.join(", ")
        ));
    }
    if summary.repinned {
        out.push_str(&format!("pin moved to: {}\n", summary.head));
    } else if !summary.pinned_commit.is_empty() && summary.pinned_commit != summary.head {
        out.push_str(&format!(
            "pin unchanged at {} (HEAD {})",
            summary.pinned_commit, summary.head
        ));
        if summary.tasks_skipped_claimed.is_empty() {
            out.push_str("; pass --repin to accept HEAD\n");
        } else {
            out.push_str(
                "; --repin deferred while tasks are under an active lease (retry after they finish)\n",
            );
        }
    }
    if !summary.tasks_requeued.is_empty() {
        out.push_str(&format!(
            "\nnext: nasca next --kind requeue --batch {}\n",
            summary.tasks_requeued.len()
        ));
    }
    write_stdout(&out)
}

/// `N <kind> task(s)` with correct singular/plural for the next-step hint.
fn task_count_phrase(kind: TaskKind, count: usize) -> String {
    let noun = if count == 1 { "task" } else { "tasks" };
    format!("{count} {} {noun}", kind.as_str())
}

pub(super) fn print_next_human(
    batch: &crate::app::NextBatch,
    kind: Option<TaskKind>,
) -> Result<(), CliError> {
    let mut out = format!(
        "claim id: {}\nclaimed tasks: {}\n",
        batch.claim_id,
        batch.tasks.len()
    );
    if let Some(expires) = &batch.lease_expires_at {
        out.push_str(&format!("lease expires: {expires}\n"));
    }
    for task in &batch.tasks {
        out.push_str(&format!(
            "  - {} {} ({})\n",
            task.kind.as_str(),
            task.target_key,
            task.task_id
        ));
    }
    out.push_str(&format!(
        "remaining: schema={} route={} requeue={} total={}\n",
        batch.remaining_counts.schema,
        batch.remaining_counts.route,
        batch.remaining_counts.requeue,
        batch.remaining_counts.total,
    ));
    if batch.tasks.is_empty() && batch.remaining_counts.total == 0 {
        out.push_str(
            "no pending tasks: run `nasca init` and `nasca discover` if this is a \
             fresh repository, or `nasca report` for current coverage\n",
        );
    } else if batch.tasks.is_empty()
        && let Some(kind) = kind
    {
        let remaining: Vec<(TaskKind, usize)> = [
            (TaskKind::Schema, batch.remaining_counts.schema),
            (TaskKind::Route, batch.remaining_counts.route),
            (TaskKind::Requeue, batch.remaining_counts.requeue),
        ]
        .into_iter()
        .filter(|(candidate, count)| *candidate != kind && *count > 0)
        .collect();
        if !remaining.is_empty() {
            let detail = remaining
                .iter()
                .map(|(kind, count)| task_count_phrase(*kind, *count))
                .collect::<Vec<_>>()
                .join(", ");
            let verb = if remaining.iter().map(|(_, count)| count).sum::<usize>() == 1 {
                "remains"
            } else {
                "remain"
            };
            out.push_str(&format!(
                "no {} tasks pending; {detail} {verb}: ",
                kind.as_str()
            ));
            if remaining.len() == 1 {
                out.push_str(&format!(
                    "run `nasca next --kind {}`\n",
                    remaining[0].0.as_str()
                ));
            } else {
                out.push_str("run `nasca next` without --kind\n");
            }
        }
    }
    write_stdout(&out)
}

pub(super) fn print_submit_human(result: &crate::app::SubmitResult) -> Result<(), CliError> {
    let mut out = format!(
        "task: {}\nclaim id: {}\nkind: {}\ntarget: {}\nproposed: {}\nkept: {}\ndropped: {}\ntask status: {}\nlease expires: {}\n",
        result.task_id,
        result.claim_id,
        result.kind.as_str(),
        result.target_key,
        result.proposed,
        result.kept,
        result.dropped,
        result.task_status,
        result.lease_expires_at,
    );
    if result.task_status == "claimed" {
        // Drop-heavy submissions keep the lease so the corrected fragment is
        // resubmitted under the same claim id (see App::submit_fragment).
        out.push_str(
            "  the task is still claimed under this claim id; fix the dropped \
             citations and resubmit with the same --claim-id\n",
        );
    }
    for drop in &result.drops {
        out.push_str(&format!(
            "  dropped {} {}: {}\n",
            drop.element_kind, drop.pointer, drop.drop_reason
        ));
    }
    for mismatch in &result.type_mismatches {
        out.push_str(&format!(
            "  type mismatch {} {}: source {} (required: {}) vs drafted {} (required: {})\n",
            mismatch.schema,
            mismatch.pointer,
            mismatch.expected(),
            mismatch.source_required,
            mismatch.observed(),
            mismatch.drafted_required,
        ));
    }
    for finding in &result.semantic_findings {
        out.push_str(&format!(
            "  semantic finding [{}] {} {}: {}\n",
            finding.kind.as_str(),
            finding.task_id,
            finding.pointer,
            finding.detail,
        ));
    }
    write_stdout(&out)
}

pub(super) fn print_renew_human(result: &crate::app::RenewResult) -> Result<(), CliError> {
    write_stdout(&format!(
        "claim id: {}\nrenewed tasks: {}\n  {}\nlease secs: {}\nclaimed at: {}\nlease expires: {}\n",
        result.claim_id,
        result.task_ids.len(),
        result.task_ids.join(", "),
        result.lease_ttl_secs,
        result.claimed_at,
        result.lease_expires_at,
    ))
}

/// The last lines of `assemble` and `verify`: what the contract leaves open.
pub(super) fn completeness_lines(summary: &CompletenessSummary) -> String {
    let documented = &summary.documented;
    let probed = &summary.live_verification;
    if documented.denominator + probed.denominator == 0 {
        return "completeness: nothing discovered yet\n".to_owned();
    }
    let mut out = format!(
        "documented: {}/{} ({}.{:02}%), unknown: {}\n",
        documented.known,
        documented.denominator,
        documented.documented_basis_points / 100,
        documented.documented_basis_points % 100,
        documented.unknown
    );
    for gap in &summary.gaps {
        out.push_str(&format!("  {}: {} unknown\n", gap.capability, gap.unknown));
    }
    if probed.denominator > 0 {
        out.push_str(&format!(
            "confirmed by a live probe: {}/{} operations\n",
            probed.known, probed.denominator
        ));
    }
    if documented.unknown + probed.unknown > 0 {
        out.push_str("run `nasca report` for details\n");
    }
    out
}

pub(super) fn print_assemble_human(result: &crate::app::AssembleResult) -> Result<(), CliError> {
    let mut out = format!(
        "openapi: {}\nevidence: {}\npaths: {}\nroutes: {}\nschemas: {}\nevidence elements: {}\n",
        result.openapi_path.display(),
        result.evidence_path.display(),
        result.counts.paths,
        result.counts.operations,
        result.counts.schemas,
        result.counts.evidence_elements,
    );
    if !result.stale.is_empty() {
        out.push_str(&format!(
            "stale citations dropped: {}\n",
            result.stale.len()
        ));
        for stale in &result.stale {
            out.push_str(&format!(
                "  {} {} {}: {}\n",
                stale.task_id, stale.element_kind, stale.pointer, stale.drop_reason
            ));
        }
    }
    if !result.observed_resets.is_empty() {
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
    }
    if !result.requeued_tasks.is_empty() {
        out.push_str(&format!(
            "requeued tasks: {}\n",
            result.requeued_tasks.join(", ")
        ));
    }
    if !result.stale.is_empty() {
        eprintln!(
            "nasca: warning: {} stale citation(s) dropped; requeued: {}",
            result.stale.len(),
            result.requeued_tasks.join(", ")
        );
    }
    if let Some(examples) = &result.examples {
        out.push_str(&example_lines(examples));
    }
    out.push_str(&completeness_lines(&result.completeness));
    write_stdout(&out)
}

/// What an assembly did with captured responses. That real data is in the
/// contract is said on stderr too.
fn example_lines(report: &crate::examples::ExamplesReport) -> String {
    use crate::core::evidence::ExampleSkip;
    use crate::examples::{ExamplesMode, HiddenAction};

    match report.mode {
        None => {
            return format!(
                "captured examples: {} not shown (use --examples redact, skip or drop)\n",
                report.captured
            );
        }
        Some(ExamplesMode::Drop) => {
            let mut out = format!(
                "captured examples: {} deleted; response excerpts in requeue tasks: {} deleted\n",
                report.captured,
                report.excerpts.unwrap_or_default()
            );
            if report.uncleared {
                out.push_str(
                    "warning: deleted text may remain in .nasca/, which could not be cleaned; \
                     run this again when nothing else uses the workspace\n",
                );
            }
            return out;
        }
        Some(ExamplesMode::Redact | ExamplesMode::Skip) => {}
    }
    let mut out = format!(
        "captured examples: {} merged, {} skipped\n",
        report.merged, report.skipped
    );
    for example in &report.decisions {
        let outcome = match example.skipped {
            None => "merged",
            Some(ExampleSkip::Unfit) => {
                "skipped, does not fit a JSON response of the contract or is too large"
            }
            Some(ExampleSkip::Undocumented) => "skipped, the response has no schema",
            Some(ExampleSkip::Sensitive) => "skipped, sensitive",
        };
        out.push_str(&format!(
            "  {} {:?}: {outcome}\n",
            example.origin.pointer, example.origin.step
        ));
        for hidden in &example.hidden {
            let action = match hidden.action {
                HiddenAction::Redacted => "sensitive",
                HiddenAction::LeftOut => "not in the contract, in",
            };
            let category = hidden
                .category
                .map(|category| format!(" ({})", category.as_str()))
                .unwrap_or_default();
            out.push_str(&format!("    {action} {:?}{category}\n", hidden.path));
        }
    }
    if report.merged > 0 {
        eprintln!(
            "nasca: warning: {} example(s) in the contract are captured data; the filter goes by \
             names and formats, so read them before you publish the contract",
            report.merged
        );
    }
    out
}

pub(super) fn print_standalone_human(
    report: &crate::standalone::StandaloneReport,
) -> Result<(), CliError> {
    let mut out = String::new();
    out.push_str("standalone verification (no workspace; completeness not checked)\n");
    out.push_str(&format!(
        "  spec: {} (sha256 {})\n",
        report.spec.display(),
        report.spec_sha256
    ));
    out.push_str(&format!(
        "  evidence: {} (sha256 {})\n",
        report.evidence.display(),
        report.evidence_sha256
    ));
    out.push_str(&format!("  repo: {}\n", report.repo.display()));
    match (
        &report.provenance.recorded_commit,
        &report.provenance.head,
        report.provenance.matches_head,
    ) {
        (Some(recorded), Some(_), Some(true)) => {
            out.push_str(&format!("  provenance: {recorded} (matches HEAD)\n"));
        }
        (Some(recorded), Some(head), _) => {
            out.push_str(&format!(
                "  provenance: {recorded} (HEAD is {head}; claims may be stale)\n"
            ));
        }
        (Some(recorded), None, _) => {
            out.push_str(&format!(
                "  provenance: {recorded} (checkout is not a git repository)\n"
            ));
        }
        _ => out.push_str("  provenance: not recorded\n"),
    }
    out.push_str(&format!("  checked: {}\n", report.checked));
    out.push_str(&format!("  valid: {}\n", report.valid));
    out.push_str(&format!("  stale: {}\n", report.stale.len()));
    for stale in &report.stale {
        out.push_str(&format!(
            "    {} [{}] {}: {}\n",
            stale.pointer, stale.element_kind, stale.evidence, stale.reason
        ));
        if let Some(detail) = &stale.detail {
            out.push_str(&format!("      {detail}\n"));
        }
    }
    out.push_str(&format!(
        "  missing evidence: {}\n",
        report.missing_evidence.len()
    ));
    for pointer in &report.missing_evidence {
        out.push_str(&format!("    {pointer}\n"));
    }
    out.push_str(&format!(
        "  orphan evidence: {}\n",
        report.orphan_evidence.len()
    ));
    for pointer in &report.orphan_evidence {
        out.push_str(&format!("    {pointer}\n"));
    }
    out.push_str(&format!(
        "  observed resets: {}\n",
        report.observed_resets.len()
    ));
    for reset in &report.observed_resets {
        match &reset.new_evidence {
            Some(retained) => out.push_str(&format!(
                "    {} [{}] {} -> {} ({})\n",
                reset.pointer, reset.element_kind, reset.previous_evidence, retained, reset.reason
            )),
            None => out.push_str(&format!(
                "    {} [{}] {} ({})\n",
                reset.pointer, reset.element_kind, reset.previous_evidence, reset.reason
            )),
        }
    }
    out.push_str(&format!(
        "  evidence errors: {}\n",
        report.evidence_errors.len()
    ));
    for error in &report.evidence_errors {
        out.push_str(&format!("    {error}\n"));
    }
    let result = if report.exit_code != 0 {
        "fail"
    } else if report.has_findings() || report.provenance.matches_head == Some(false) {
        "findings (pass --strict to fail)"
    } else {
        "pass"
    };
    out.push_str(&format!("result: {result} (exit {})\n", report.exit_code));
    write_stdout(&out)
}

pub(super) fn print_find_schema_human(
    result: &crate::query::SchemaSearchResult,
) -> Result<(), CliError> {
    let mut out = String::new();
    out.push_str(&format!(
        "schemas: {} matched, {} returned (offset {}{})\n",
        result.total,
        result.returned,
        result.offset,
        if result.truncated { ", truncated" } else { "" }
    ));
    for schema in &result.matches {
        out.push_str(&format!(
            "  {} [{}] {} ({})\n",
            schema.schema, schema.status, schema.pointer, schema.task_id
        ));
        for property in &schema.matched_properties {
            out.push_str(&format!(
                "    {} {} {}",
                property.pointer, property.schema_type, property.name
            ));
            if let Some(format) = &property.format {
                out.push_str(&format!(" format={format}"));
            }
            if let Some(grade) = &property.grade {
                out.push_str(&format!(" grade={grade}"));
            }
            out.push('\n');
        }
    }
    write_stdout(&out)
}

pub(super) fn print_usages_human(result: &crate::query::UsagesResult) -> Result<(), CliError> {
    let mut out = String::new();
    out.push_str(&format!(
        "usages of schema {} (resolved: {}): {} matched, {} returned (offset {}{})\n",
        result.schema,
        result.resolved,
        result.total,
        result.returned,
        result.offset,
        if result.truncated { ", truncated" } else { "" }
    ));
    for usage in &result.operations {
        out.push_str(&format!(
            "  {} ({}) chain={} path={}\n",
            usage.operation,
            usage.task_id,
            usage.schema_chain.join(" -> "),
            usage.reference_path.join(" -> ")
        ));
    }
    for note in &result.notes {
        out.push_str(&format!("note: {note}\n"));
    }
    write_stdout(&out)
}

pub(super) fn print_citations_human(
    result: &crate::query::CitationsResult,
) -> Result<(), CliError> {
    let mut out = String::new();
    let range = match (result.line_start, result.line_end) {
        (Some(start), Some(end)) => format!(":{start}-{end}"),
        _ => String::new(),
    };
    out.push_str(&format!(
        "citations for {}{}: {} matched, {} returned (offset {}{})\n",
        result.file,
        range,
        result.total,
        result.returned,
        result.offset,
        if result.truncated { ", truncated" } else { "" }
    ));
    for entry in &result.matches {
        let location = entry
            .citation
            .as_ref()
            .map(|citation| {
                format!(
                    "{}:{}-{}",
                    citation.file, citation.start_line, citation.end_line
                )
            })
            .unwrap_or_else(|| "?".to_owned());
        out.push_str(&format!(
            "  {} [{}] {} ({}) {}\n",
            entry.pointer,
            entry.element_kind.as_deref().unwrap_or("?"),
            entry.grade,
            entry.task_id,
            location
        ));
    }
    write_stdout(&out)
}
