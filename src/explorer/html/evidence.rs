//! Coverage, evidence explorer table/filters, and endpoint tree rendering.

use super::*;

pub(super) fn render_coverage(out: &mut String, report: &Report) {
    section_open(out, "coverage", "Coverage and evidence mix");
    out.push_str("<div class=\"grid\">\n");
    render_route_coverage(out, &report.route_coverage);
    render_schema_coverage(out, &report.schema_coverage);
    render_drop_rate(out, &report.drop_rate);
    render_evidence_mix(out, &report.evidence_mix);
    render_dependencies(out, &report.dependencies);
    out.push_str("</div>\n</section>\n");
}

pub(super) fn render_route_coverage(out: &mut String, coverage: &RouteCoverage) {
    out.push_str("<div class=\"subpanel\"><h3>Route coverage</h3>");
    kv_table(
        out,
        "Route tasks by lifecycle status",
        &[
            ("Total", quantity(coverage.total)),
            ("Done", quantity(coverage.done)),
            ("Pending", quantity(coverage.pending)),
            ("Claimed", quantity(coverage.claimed)),
            ("Excluded", quantity(coverage.excluded)),
            ("Unaccounted", quantity(coverage.unaccounted)),
        ],
    );
    map_table(out, "Excluded by reason", &coverage.excluded_reasons);
    out.push_str("</div>\n");
}

pub(super) fn render_schema_coverage(out: &mut String, coverage: &SchemaCoverage) {
    out.push_str("<div class=\"subpanel\"><h3>Schema coverage</h3>");
    kv_table(
        out,
        "Schema tasks by lifecycle status",
        &[
            ("Total", quantity(coverage.total)),
            ("Done", quantity(coverage.done)),
            ("Pending", quantity(coverage.pending)),
            ("Claimed", quantity(coverage.claimed)),
            ("Excluded", quantity(coverage.excluded)),
            ("Reachable", quantity(coverage.reachable)),
            ("Parked", quantity(coverage.parked)),
        ],
    );
    map_table(out, "Excluded by reason", &coverage.excluded_reasons);
    out.push_str("</div>\n");
}

pub(super) fn render_drop_rate(out: &mut String, drop: &DropRate) {
    out.push_str("<div class=\"subpanel\"><h3>Drop rate</h3>");
    kv_table(
        out,
        "Citation-gate drops",
        &[
            ("Dropped", quantity(drop.dropped)),
            ("Kept", quantity(drop.kept)),
            ("Proposed", quantity(drop.proposed)),
            (
                "Rate",
                format!(
                    "{}/{} ({} basis points, {})",
                    drop.rate.numerator,
                    drop.rate.denominator,
                    drop.rate.basis_points,
                    percent(drop.rate.basis_points)
                ),
            ),
        ],
    );
    map_table(out, "By element kind", &drop.by_element_kind);
    map_table(out, "By drop reason", &drop.by_drop_reason);
    out.push_str("</div>\n");
}

pub(super) fn render_evidence_mix(out: &mut String, mix: &EvidenceMix) {
    out.push_str("<div class=\"subpanel\"><h3>Evidence mix</h3>");
    out.push_str(
        "<table class=\"kv\"><caption>Kept elements by evidence grade</caption>\
         <thead><tr><th scope=\"col\">Grade</th><th scope=\"col\">Count</th>\
         <th scope=\"col\">Share</th></tr></thead><tbody>",
    );
    for (grade, count) in [
        ("static", mix.static_count),
        ("cited", mix.cited),
        ("inferred", mix.inferred),
        ("observed", mix.observed),
    ] {
        let rate = Rate::from_counts(count, mix.total);
        out.push_str(&format!(
            "<tr><th scope=\"row\">{}</th><td>{count}</td><td>{}</td></tr>",
            escape_html(grade),
            percent(rate.basis_points)
        ));
    }
    out.push_str(&format!(
        "<tr><th scope=\"row\">total</th><td>{}</td><td>{}</td></tr>\
         </tbody></table></div>\n",
        mix.total,
        percent(Rate::from_counts(mix.total, mix.total).basis_points)
    ));
}

pub(super) fn render_dependencies(out: &mut String, dependencies: &DependencyStats) {
    out.push_str("<div class=\"subpanel\"><h3>Dependencies</h3>");
    kv_table(
        out,
        "Declared dependency evidence (issue #103)",
        &[
            ("Elements", quantity(dependencies.elements)),
            (
                "With dependencies",
                quantity(dependencies.with_dependencies),
            ),
            (
                "Without dependencies",
                quantity(dependencies.without_dependencies),
            ),
            (
                "Unknown (empty is not proof of none)",
                quantity(dependencies.unknown),
            ),
            ("Partial (status unknown)", quantity(dependencies.partial)),
            ("Total dependencies", quantity(dependencies.total)),
        ],
    );
    map_table(out, "By kind", &dependencies.by_kind);
    out.push_str("</div>\n");
}

pub(super) fn render_evidence(out: &mut String, data: &ExplorerData) {
    let kept = data.rows.iter().filter(|row| row.source == "kept").count();
    let dropped = data.rows.len() - kept;
    out.push_str(
        "<section id=\"evidence\" class=\"panel\" aria-labelledby=\"evidence-title\">\n\
         <h2 id=\"evidence-title\">Evidence</h2>\n\
         <p>One row per kept or dropped element. Filters and column sorting are \
         progressive enhancements; the table is complete without JavaScript.</p>\n",
    );
    out.push_str(
        "<noscript><p class=\"muted\">JavaScript is disabled: filters, sorting, and the \
         detail panel are unavailable, but every row is still listed below.</p></noscript>\n",
    );
    render_toolbar(out, data);
    out.push_str(&format!(
        "<p id=\"evidence-count\" role=\"status\" aria-live=\"polite\">{} of {} evidence rows shown</p>\n",
        data.rows.len(),
        data.rows.len()
    ));
    out.push_str("<div class=\"table-wrap\">\n<table id=\"evidence-table\" class=\"evidence\">\n");
    out.push_str(&format!(
        "<caption>Evidence elements: {} kept, {} dropped. Select a column header to sort, \
         or use the filters above.</caption>\n",
        kept, dropped
    ));
    out.push_str(
        "<thead><tr>\
         <th scope=\"col\" data-sort=\"pointer\" aria-sort=\"none\"><button type=\"button\">Pointer</button></th>\
         <th scope=\"col\" data-sort=\"grade\" aria-sort=\"none\"><button type=\"button\">Grade</button></th>\
         <th scope=\"col\" data-sort=\"kind\" aria-sort=\"none\"><button type=\"button\">Kind</button></th>\
         <th scope=\"col\" data-sort=\"citation\" aria-sort=\"none\"><button type=\"button\">Citation</button></th>\
         <th scope=\"col\" data-sort=\"task\" aria-sort=\"none\"><button type=\"button\">Task</button></th>\
         <th scope=\"col\" data-sort=\"status\" aria-sort=\"none\"><button type=\"button\">Status</button></th>\
         <th scope=\"col\"><span class=\"muted\">Details</span></th>\
         </tr></thead>\n<tbody>\n",
    );
    for (order, row) in data.rows.iter().enumerate() {
        render_evidence_row(out, data, row, order);
    }
    out.push_str("</tbody>\n</table>\n</div>\n");
    render_detail_panel(out);
    out.push_str("</section>\n");
}

pub(super) fn render_toolbar(out: &mut String, data: &ExplorerData) {
    out.push_str("<div class=\"toolbar\">\n");
    field_text(
        out,
        "Search",
        "filter-search",
        "search",
        "pointer, file, task, reason",
    );
    field_text(
        out,
        "Path",
        "filter-path",
        "search",
        "pointer or cited file path",
    );
    field_select(
        out,
        "Grade",
        "filter-grade",
        "All grades",
        &["static", "cited", "inferred", "observed", "dropped"],
        &data.facets.grades,
    );
    field_select_map(out, "Kind", "filter-kind", "All kinds", &data.facets.kinds);
    field_select_map(out, "Task", "filter-task", "All tasks", &data.facets.tasks);
    field_select(
        out,
        "Status",
        "filter-status",
        "All statuses",
        &["done", "claimed", "pending", "excluded", "dropped"],
        &data.facets.statuses,
    );
    out.push_str(
        "<div class=\"field\"><span class=\"label\">&nbsp;</span>\
         <button type=\"button\" id=\"filter-reset\" class=\"secondary\">Reset filters</button></div>\n",
    );
    out.push_str("</div>\n");
}

pub(super) fn field_text(out: &mut String, label: &str, id: &str, kind: &str, placeholder: &str) {
    out.push_str(&format!(
        "<div class=\"field\"><label for=\"{id}\">{}</label>\
         <input id=\"{id}\" type=\"{kind}\" placeholder=\"{}\"></div>\n",
        escape_html(label),
        escape_html(placeholder)
    ));
}

pub(super) fn field_select(
    out: &mut String,
    label: &str,
    id: &str,
    all: &str,
    values: &[&str],
    counts: &BTreeMap<String, usize>,
) {
    out.push_str(&format!(
        "<div class=\"field\"><label for=\"{id}\">{}</label><select id=\"{id}\">\
         <option value=\"\">{}</option>",
        escape_html(label),
        escape_html(all)
    ));
    let mut seen = Vec::new();
    for value in values {
        seen.push(*value);
        let count = counts.get(*value).copied().unwrap_or(0);
        out.push_str(&format!(
            "<option value=\"{}\">{} ({count})</option>",
            escape_html(value),
            escape_html(value)
        ));
    }
    for (value, count) in counts {
        if seen.contains(&value.as_str()) {
            continue;
        }
        out.push_str(&format!(
            "<option value=\"{}\">{} ({count})</option>",
            escape_html(value),
            escape_html(value)
        ));
    }
    out.push_str("</select></div>\n");
}

pub(super) fn field_select_map(
    out: &mut String,
    label: &str,
    id: &str,
    all: &str,
    counts: &BTreeMap<String, usize>,
) {
    out.push_str(&format!(
        "<div class=\"field\"><label for=\"{id}\">{}</label><select id=\"{id}\">\
         <option value=\"\">{}</option>",
        escape_html(label),
        escape_html(all)
    ));
    for (value, count) in counts {
        out.push_str(&format!(
            "<option value=\"{}\">{} ({count})</option>",
            escape_html(value),
            escape_html(value)
        ));
    }
    out.push_str("</select></div>\n");
}

pub(super) fn render_evidence_row(
    out: &mut String,
    data: &ExplorerData,
    row: &EvidenceRow,
    order: usize,
) {
    let description = data
        .descriptions
        .get(&row.pointer)
        .map(String::as_str)
        .unwrap_or("");
    let search = format!(
        "{} {} {} {} {} {} {} {} {}",
        row.pointer,
        row.task_id,
        row.target_key,
        row.element_kind,
        row.grade,
        row.status,
        row.drop_reason.as_deref().unwrap_or(""),
        row.file.as_deref().unwrap_or(""),
        description
    )
    .to_lowercase();
    let citation = match (&row.file, row.start_line, row.end_line) {
        (Some(file), Some(start), Some(end)) => format!("{file}:{start}-{end}"),
        (Some(file), _, _) => file.clone(),
        _ => String::new(),
    };
    let citation_sort = format!(
        "{}-{:010}",
        row.file.as_deref().unwrap_or("").to_lowercase(),
        row.start_line.unwrap_or(0)
    );
    out.push_str(&format!(
        "<tr id=\"row-{id}\" data-row=\"{id}\" data-task=\"{task}\" data-pointer=\"{pointer}\" \
         data-grade=\"{grade_family}\" data-evidence=\"{grade}\" data-kind=\"{kind}\" data-status=\"{status}\" \
         data-citation=\"{citation}\" data-drop-reason=\"{drop_reason}\" \
         data-search=\"{search}\" data-sort-pointer=\"{sort_pointer}\" \
         data-sort-grade=\"{sort_grade}\" data-sort-kind=\"{sort_kind}\" \
         data-sort-citation=\"{sort_citation}\" data-sort-task=\"{sort_task}\" \
         data-sort-status=\"{sort_status}\" data-order=\"{order}\">\n",
        id = escape_html(&row.id),
        task = escape_html(&row.task_id),
        pointer = escape_html(&row.pointer),
        grade_family = escape_html(&row.grade_family),
        grade = escape_html(&row.grade),
        kind = escape_html(&row.element_kind),
        status = escape_html(&row.status),
        citation = escape_html(&citation),
        drop_reason = escape_html(row.drop_reason.as_deref().unwrap_or("")),
        search = escape_html(&search),
        sort_pointer = escape_html(&row.pointer.to_lowercase()),
        sort_grade = escape_html(&grade_sort_key(&row.grade)),
        sort_kind = escape_html(&row.element_kind.to_lowercase()),
        sort_citation = escape_html(&citation_sort),
        sort_task = escape_html(&row.task_id.to_lowercase()),
        sort_status = escape_html(&status_sort_key(&row.status)),
    ));
    out.push_str(&format!(
        "<td><code>{}</code></td>\n",
        escape_html(&row.pointer)
    ));
    out.push_str(&format!(
        "<td><span class=\"badge grade-{}\">{}</span></td>\n",
        escape_html(&row.grade_family),
        escape_html(&row.grade)
    ));
    out.push_str(&format!("<td>{}</td>\n", escape_html(&row.element_kind)));
    if citation.is_empty() {
        out.push_str("<td><span class=\"muted\">-</span></td>\n");
    } else {
        out.push_str(&format!(
            "<td><span class=\"mono\">{}</span></td>\n",
            escape_html(&citation)
        ));
    }
    out.push_str(&format!(
        "<td><code>{}</code></td>\n",
        escape_html(&row.task_id)
    ));
    if row.source == "dropped" {
        out.push_str(&format!(
            "<td><span class=\"badge status-dropped\">dropped</span> \
             <span class=\"muted\">{}</span></td>\n",
            escape_html(row.drop_reason.as_deref().unwrap_or("unknown"))
        ));
    } else {
        out.push_str(&format!(
            "<td><span class=\"badge status-{}\">{}</span></td>\n",
            escape_html(&slug(&row.status)),
            escape_html(&row.status)
        ));
    }
    out.push_str(&format!(
        "<td><button type=\"button\" class=\"secondary detail-button\" data-detail=\"{}\" \
         aria-label=\"Show details for {}\">Details</button></td>\n</tr>\n",
        escape_html(&row.id),
        escape_html(&row.pointer)
    ));
}

pub(super) fn render_detail_panel(out: &mut String) {
    out.push_str(
        "<section id=\"detail\" class=\"detail\" aria-labelledby=\"detail-title\" hidden>\n\
         <div class=\"detail-head\">\
         <h2 id=\"detail-title\" tabindex=\"-1\">Element details</h2>\
         <button type=\"button\" id=\"detail-close\" class=\"secondary\">Close</button>\
         </div>\n<div id=\"detail-body\"></div>\n</section>\n",
    );
}

pub(super) fn render_tree(out: &mut String, data: &ExplorerData) {
    out.push_str(
        "<section id=\"tree\" class=\"panel\" aria-labelledby=\"tree-title\">\n\
         <h2 id=\"tree-title\">Endpoint tree</h2>\n\
         <p>Tasks grouped by kind. Expand a task to filter the evidence table to it; \
         the tree is native <code>details</code>/<code>summary</code>, so it works \
         without JavaScript.</p>\n",
    );
    if data.tasks.is_empty() {
        out.push_str("<p class=\"muted\">No tasks are stored in this workspace.</p>\n");
        out.push_str("</section>\n");
        return;
    }
    let mut groups: BTreeMap<&str, Vec<&TaskNode>> = BTreeMap::new();
    for task in &data.tasks {
        groups.entry(task.kind.as_str()).or_default().push(task);
    }
    out.push_str("<div class=\"tree\">\n");
    let mut first = true;
    for kind in ["route", "schema", "requeue"] {
        if let Some(tasks) = groups.remove(kind) {
            render_tree_group(out, kind, &tasks, first);
            first = false;
        }
    }
    for (kind, tasks) in groups {
        render_tree_group(out, kind, &tasks, first);
        first = false;
    }
    out.push_str("</div>\n</section>\n");
}

pub(super) fn render_tree_group(out: &mut String, kind: &str, tasks: &[&TaskNode], open: bool) {
    out.push_str(&format!(
        "<details class=\"tree-kind\"{}><summary>{}</summary>\n<ul class=\"tree\">\n",
        if open { " open" } else { "" },
        escape_html(&format!("{kind} ({})", tasks.len()))
    ));
    for task in tasks {
        let kept = task.kept;
        let dropped = task.dropped;
        let counts = if dropped == 0 {
            format!("{kept} kept")
        } else {
            format!("{kept} kept · {dropped} dropped")
        };
        out.push_str(&format!(
            "<li><details class=\"tree-task\"><summary>\
             <span class=\"task-id\">{}</span> \
             <span class=\"badge status-{}\">{}</span> \
             <span class=\"muted\">{}</span></summary>\n<div class=\"tree-body\">\n",
            escape_html(&task.target_key),
            escape_html(&slug(&task.status)),
            escape_html(&task.status),
            escape_html(&counts)
        ));
        out.push_str(&format!(
            "<p class=\"mono\">{}</p>\n",
            escape_html(&task.id)
        ));
        let mut provenance = Vec::new();
        if let Some(transport) = &task.transport {
            provenance.push(format!("transport {transport}"));
        }
        if let Some(discovery) = &task.discovery_source {
            provenance.push(format!("discovery {discovery}"));
        }
        if let Some(reason) = &task.reason {
            provenance.push(format!("reason {reason}"));
        }
        if !provenance.is_empty() {
            out.push_str(&format!(
                "<p class=\"muted\">{}</p>\n",
                escape_html(&provenance.join(", "))
            ));
        }
        if kept + dropped > 0 {
            out.push_str(&format!(
                "<p><button type=\"button\" class=\"secondary\" data-filter-task=\"{}\">\
                 Filter evidence</button></p>\n",
                escape_html(&task.id)
            ));
        } else {
            out.push_str("<p class=\"muted\">No stored elements for this task.</p>\n");
        }
        if !task.grades.is_empty() {
            out.push_str("<ul class=\"chips\">\n");
            for (grade, count) in &task.grades {
                out.push_str(&format!(
                    "<li><span class=\"badge grade-{}\">{} ×{count}</span></li>\n",
                    escape_html(grade),
                    escape_html(grade)
                ));
            }
            out.push_str("</ul>\n");
        }
        out.push_str("</div></details></li>\n");
    }
    out.push_str("</ul></details>\n");
}
