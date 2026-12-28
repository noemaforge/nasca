//! Completeness, findings, hygiene requeues, and probe-run sections.

use super::*;

pub(super) fn render_completeness(out: &mut String, completeness: &CompletenessReport) {
    section_open(out, "completeness", "Contract completeness");
    out.push_str(
        "<p>Read-only classification of stored contract elements (issue #102): \
         <strong>known</strong> evidence exists, <strong>absent</strong> was positively \
         established, <strong>unknown</strong> cannot be determined from stored state, \
         and <strong>not applicable</strong> means the capability cannot apply. \
         The denominator is <code>known + unknown</code>.</p>\n",
    );
    out.push_str("<div class=\"subpanel\"><h3>Totals</h3>");
    render_tally(out, &completeness.totals);
    out.push_str("</div>\n");
    out.push_str("<div class=\"subpanel\"><h3>By status</h3>");
    map_table(out, "Rows by status", &completeness.by_status);
    out.push_str("</div>\n");
    out.push_str("<div class=\"subpanel\"><h3>By capability</h3>");
    out.push_str(
        "<table class=\"kv\"><caption>Per-capability classification</caption>\
         <thead><tr><th scope=\"col\">Capability</th><th scope=\"col\">Known</th>\
         <th scope=\"col\">Absent</th><th scope=\"col\">Unknown</th>\
         <th scope=\"col\">N/A</th><th scope=\"col\">Denominator</th>\
         <th scope=\"col\">Documented</th><th scope=\"col\">Grades</th>\
         <th scope=\"col\">Reasons</th></tr></thead><tbody>",
    );
    for (capability, tally) in &completeness.by_capability {
        out.push_str(&format!(
            "<tr><th scope=\"row\">{}</th><td>{}</td><td>{}</td><td>{}</td><td>{}</td>\
             <td>{}</td><td>{} ({})</td><td>{}</td><td>{}</td></tr>",
            escape_html(capability),
            tally.known,
            tally.absent,
            tally.unknown,
            tally.not_applicable,
            tally.denominator,
            tally.documented_basis_points,
            percent(tally.documented_basis_points),
            escape_html(&join_counts(&tally.by_grade)),
            escape_html(&join_counts(&tally.by_reason))
        ));
    }
    out.push_str("</tbody></table></div>\n");
    out.push_str("<div class=\"subpanel\"><h3>Rows</h3>");
    if completeness.rows.is_empty() {
        out.push_str("<p class=\"muted\">No completeness rows are stored.</p>\n");
    } else {
        out.push_str(
            "<div class=\"table-wrap\"><table class=\"kv\"><caption>Every classified element</caption>\
             <thead><tr><th scope=\"col\">Subject</th><th scope=\"col\">Capability</th>\
             <th scope=\"col\">Status</th><th scope=\"col\">Reason</th>\
             <th scope=\"col\">Pointer</th></tr></thead><tbody>",
        );
        for row in &completeness.rows {
            render_completeness_row(out, row);
        }
        out.push_str("</tbody></table></div>\n");
    }
    out.push_str("</div>\n</section>\n");
}

pub(super) fn render_tally(out: &mut String, tally: &CompletenessTally) {
    kv_table(
        out,
        "Completeness tally",
        &[
            ("Known", quantity(tally.known)),
            ("Absent", quantity(tally.absent)),
            ("Unknown", quantity(tally.unknown)),
            ("Not applicable", quantity(tally.not_applicable)),
            ("Denominator", quantity(tally.denominator)),
            (
                "Documented",
                format!(
                    "{} basis points ({})",
                    tally.documented_basis_points,
                    percent(tally.documented_basis_points)
                ),
            ),
            ("By grade", join_counts(&tally.by_grade)),
            ("By reason", join_counts(&tally.by_reason)),
        ],
    );
}

pub(super) fn render_completeness_row(out: &mut String, row: &CompletenessRow) {
    out.push_str(&format!(
        "<tr><td><code>{}</code></td><td>{}</td><td><span class=\"badge status-{}\">{}</span></td>\
         <td>{}</td><td><code>{}</code></td></tr>",
        escape_html(&row.subject),
        escape_html(&row.capability),
        escape_html(&slug(row.status.as_str())),
        escape_html(row.status.as_str()),
        row.reason
            .as_deref()
            .map(escape_html)
            .unwrap_or_else(|| "<span class=\"muted\">-</span>".to_owned()),
        row.pointer
            .as_deref()
            .map(escape_html)
            .unwrap_or_else(|| "<span class=\"muted\">-</span>".to_owned())
    ));
}

pub(super) fn render_findings(out: &mut String, report: &Report) {
    section_open(out, "findings", "Findings");
    out.push_str(&format!(
        "<div class=\"subpanel\"><h3>Type mismatches ({})</h3>\n",
        report.type_mismatches.total
    ));
    if report.type_mismatches.examples.is_empty() {
        out.push_str("<p class=\"muted\">No stored type mismatches.</p>\n");
    } else {
        out.push_str(
            "<div class=\"table-wrap\"><table class=\"kv\"><caption>Stored schema/property type mismatches</caption>\
             <thead><tr><th scope=\"col\">Schema</th><th scope=\"col\">Property</th>\
             <th scope=\"col\">Pointer</th><th scope=\"col\">Source type</th>\
             <th scope=\"col\">Drafted type</th><th scope=\"col\">Required</th>\
             <th scope=\"col\">Explain</th></tr></thead><tbody>",
        );
        for mismatch in &report.type_mismatches.examples {
            out.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td><code>{}</code></td><td>{}</td><td>{}</td>\
                 <td>{} / {}</td><td>{}</td></tr>",
                escape_html(&mismatch.schema),
                escape_html(&mismatch.property),
                escape_html(&mismatch.pointer),
                escape_html(mismatch.source_type.as_deref().unwrap_or("-")),
                escape_html(mismatch.drafted_type.as_deref().unwrap_or("-")),
                mismatch.source_required,
                mismatch.drafted_required,
                filter_button(&mismatch.pointer)
            ));
        }
        out.push_str("</tbody></table></div>\n");
    }
    out.push_str("</div>\n");
    out.push_str(&format!(
        "<div class=\"subpanel\"><h3>Semantic findings ({})</h3>\n",
        report.semantic_findings.total
    ));
    if report.semantic_findings.examples.is_empty() {
        out.push_str("<p class=\"muted\">No stored semantic findings.</p>\n");
    } else {
        out.push_str(
            "<div class=\"table-wrap\"><table class=\"kv\"><caption>Stored semantic consistency findings</caption>\
             <thead><tr><th scope=\"col\">Kind</th><th scope=\"col\">Confidence</th>\
             <th scope=\"col\">Task</th><th scope=\"col\">Pointer</th>\
             <th scope=\"col\">Element</th><th scope=\"col\">Detail</th>\
             <th scope=\"col\">Expected</th><th scope=\"col\">Observed</th>\
             <th scope=\"col\">Explain</th></tr></thead><tbody>",
        );
        for finding in &report.semantic_findings.examples {
            out.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td><code>{}</code></td><td><code>{}</code></td>\
                 <td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape_html(finding.kind.as_str()),
                escape_html(finding.confidence.as_str()),
                escape_html(&finding.task_id),
                escape_html(&finding.pointer),
                escape_html(&finding.element_kind),
                escape_html(&finding.detail),
                escape_html(finding.expected.as_deref().unwrap_or("-")),
                escape_html(finding.observed.as_deref().unwrap_or("-")),
                filter_button(&finding.pointer)
            ));
        }
        out.push_str("</tbody></table></div>\n");
    }
    out.push_str("</div>\n</section>\n");
}

pub(super) fn filter_button(pointer: &str) -> String {
    if pointer.is_empty() {
        return "<span class=\"muted\">-</span>".to_owned();
    }
    format!(
        "<button type=\"button\" class=\"linkish\" data-filter-pointer=\"{}\">Filter evidence</button>",
        escape_html(pointer)
    )
}

pub(super) fn render_hygiene(out: &mut String, data: &ExplorerData) {
    section_open(out, "hygiene", "Hygiene and requeue tasks");
    let requeues: Vec<&TaskNode> = data
        .tasks
        .iter()
        .filter(|task| task.kind == "requeue")
        .collect();
    if requeues.is_empty() {
        out.push_str("<p class=\"muted\">No requeue tasks are stored.</p>\n");
        out.push_str("</section>\n");
        return;
    }
    out.push_str(&format!(
        "<p>{} requeue task(s), including adapter route exclusions. Each row shows the stored \
         reason, finding, canonical task, and requeue chain from <code>nasca explain</code>.</p>\n",
        requeues.len()
    ));
    out.push_str(
        "<div class=\"table-wrap\"><table class=\"kv\"><caption>Requeue provenance</caption>\
         <thead><tr><th scope=\"col\">Task</th><th scope=\"col\">Target</th>\
         <th scope=\"col\">Status</th><th scope=\"col\">Reason</th>\
         <th scope=\"col\">Finding</th><th scope=\"col\">Pointer</th>\
         <th scope=\"col\">Canonical task</th><th scope=\"col\">Expected</th>\
         <th scope=\"col\">Observed</th><th scope=\"col\">Chain</th>\
         </tr></thead><tbody>",
    );
    let by_task_id: BTreeMap<&str, &RequeueExplanation> = data
        .requeues
        .iter()
        .map(|requeue| (requeue.task_id.as_str(), requeue))
        .collect();
    for task in requeues {
        let explanation = by_task_id.get(task.id.as_str()).copied();
        render_requeue_row(out, task, explanation);
    }
    out.push_str("</tbody></table></div>\n</section>\n");
}

pub(super) fn render_requeue_row(
    out: &mut String,
    task: &TaskNode,
    requeue: Option<&RequeueExplanation>,
) {
    let cell = |value: Option<&str>| {
        value
            .map(escape_html)
            .unwrap_or_else(|| "<span class=\"muted\">-</span>".to_owned())
    };
    let chain = requeue
        .map(|requeue| requeue.chain.join(" -> "))
        .unwrap_or_default();
    out.push_str(&format!(
        "<tr><td><code>{}</code></td><td>{}</td><td><span class=\"badge status-{}\">{}</span></td>\
         <td>{}</td><td>{}</td><td><code>{}</code></td><td><code>{}</code></td>\
         <td>{}</td><td>{}</td><td>{}</td></tr>",
        escape_html(&task.id),
        escape_html(&task.target_key),
        escape_html(&slug(&task.status)),
        escape_html(&task.status),
        cell(requeue.map(|requeue| requeue.reason.as_str())),
        cell(requeue.and_then(|requeue| requeue.hygiene_finding.as_deref())),
        cell(requeue.and_then(|requeue| requeue.pointer.as_deref())),
        cell(requeue.and_then(|requeue| requeue.canonical_task_id.as_deref())),
        cell(requeue.and_then(|requeue| requeue.expected.as_deref())),
        cell(requeue.and_then(|requeue| requeue.observed.as_deref())),
        cell(if chain.is_empty() {
            None
        } else {
            Some(chain.as_str())
        })
    ));
}

pub(super) fn render_probes(out: &mut String, report: &Report) {
    section_open(out, "probes", "Probe runs");
    let probes = &report.probes;
    kv_table(
        out,
        "Probe-run totals",
        &[
            ("Runs", quantity(probes.runs)),
            ("Finished", quantity(probes.finished)),
            ("Unfinished", quantity(probes.unfinished)),
        ],
    );
    if probes.entries.is_empty() {
        out.push_str("<p class=\"muted\">No probe runs are stored.</p>\n");
        out.push_str("</section>\n");
        return;
    }
    out.push_str(
        "<div class=\"table-wrap\"><table class=\"kv\"><caption>Probe runs in store order</caption>\
         <thead><tr><th scope=\"col\">Id</th><th scope=\"col\">Base URL</th>\
         <th scope=\"col\">Started</th><th scope=\"col\">Finished</th>\
         <th scope=\"col\">Summary</th></tr></thead><tbody>",
    );
    for entry in &probes.entries {
        let summary = entry
            .summary
            .as_ref()
            .map(|summary| {
                let text =
                    serde_json::to_string_pretty(summary).unwrap_or_else(|_| summary.to_string());
                format!(
                    "<details><summary>summary</summary><pre><code>{}</code></pre></details>",
                    escape_html(&text)
                )
            })
            .unwrap_or_else(|| "<span class=\"muted\">-</span>".to_owned());
        out.push_str(&format!(
            "<tr><td>{}</td><td><code>{}</code></td><td>{}</td><td>{}</td><td>{}</td></tr>",
            entry
                .id
                .map(|id| id.to_string())
                .unwrap_or_else(|| "-".to_owned()),
            escape_html(&entry.base_url),
            escape_html(&entry.started_at),
            escape_html(entry.finished_at.as_deref().unwrap_or("-")),
            summary
        ));
    }
    out.push_str("</tbody></table></div>\n</section>\n");
}
