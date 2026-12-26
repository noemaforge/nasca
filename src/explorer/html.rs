//! HTML rendering for the evidence explorer (issue #116).
//!
//! Every workspace string is escaped on the way into HTML, and the embedded
//! JSON escapes `<`, `>`, `&`, U+2028, and U+2029 so stored text can never
//! close the data script element. The inline JavaScript builds the detail
//! panel with DOM nodes and `textContent` only; it never assigns markup.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::app::{
    DependencyStats, DropRate, EvidenceMix, Rate, Report, RouteCoverage, SchemaCoverage,
};
use crate::completeness::{CompletenessReport, CompletenessRow, CompletenessTally};
use crate::explain::RequeueExplanation;

use super::{EvidenceRow, ExplorerData, TaskNode};

/// Render the explorer as one self-contained HTML document.
///
/// `report` is the workspace report the explorer data was built from; it
/// supplies the static scorecard sections. Returns only a JSON embedding
/// error, which cannot happen for the explorer's own serializable data.
pub fn render_html(data: &ExplorerData, report: &Report) -> Result<String, serde_json::Error> {
    let embedded = embed_json(data)?;
    let mut out = String::with_capacity(embedded.len() + 48 * 1024);
    out.push_str("<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
    out.push_str(
        "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"color-scheme\" content=\"light dark\">\n\
         <title>Nasca evidence explorer</title>\n<style>\n",
    );
    out.push_str(STYLE);
    out.push_str("</style>\n</head>\n<body>\n");
    out.push_str("<a class=\"skip-link\" href=\"#main\">Skip to content</a>\n");
    render_header(&mut out, data);
    out.push_str("<main id=\"main\">\n");
    render_summary(&mut out, data, report);
    render_coverage(&mut out, report);
    render_evidence(&mut out, data);
    render_tree(&mut out, data);
    render_completeness(&mut out, &report.completeness);
    render_findings(&mut out, report);
    render_hygiene(&mut out, data);
    render_probes(&mut out, report);
    out.push_str("</main>\n");
    render_footer(&mut out, data);
    out.push_str("<script type=\"application/json\" id=\"nasca-data\">");
    out.push_str(&embedded);
    out.push_str("</script>\n<script>\n");
    out.push_str(SCRIPT);
    out.push_str("</script>\n</body>\n</html>\n");
    Ok(out)
}

// ---------------------------------------------------------------------------
// Escaping and small formatting helpers
// ---------------------------------------------------------------------------

/// Escape a string for HTML text and double-quoted attribute values.
fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(character),
        }
    }
    out
}

/// Serialize `value` for a `<script type="application/json">` element.
///
/// `<`, `>`, and `&` become JSON `\u` escapes (valid inside strings, and the
/// only place they can occur in JSON), so `</script>` and `<!--` can never
/// appear in the payload. U+2028/U+2029 are escaped for older JavaScript
/// parsers.
fn embed_json<T: Serialize>(value: &T) -> Result<String, serde_json::Error> {
    let json = serde_json::to_string(value)?;
    let mut out = String::with_capacity(json.len());
    for character in json.chars() {
        match character {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(character),
        }
    }
    Ok(out)
}

/// Format basis points as a percentage with two decimals (`1234` -> `12.34%`).
fn percent(basis_points: u32) -> String {
    format!("{}.{:02}%", basis_points / 100, basis_points % 100)
}

/// Lowercase CSS-class-safe spelling of a stored value.
fn slug(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        if character.is_ascii_alphanumeric() {
            out.push(character.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_owned()
}

/// Stable sort rank for an evidence grade: weakest first, drops last.
fn grade_sort_key(grade: &str) -> String {
    if let Some(count) = grade.strip_prefix("observed:") {
        let count = count.parse::<u32>().unwrap_or(u32::MAX);
        return format!("3-observed-{count:010}");
    }
    let family = match grade {
        "inferred" => 0,
        "cited" => 1,
        "static" => 2,
        "dropped" => 4,
        _ => 5,
    };
    format!("{family}-{}", grade.to_ascii_lowercase())
}

/// Stable sort rank for a lifecycle status.
fn status_sort_key(status: &str) -> String {
    let rank = match status {
        "done" => 0,
        "claimed" => 1,
        "pending" => 2,
        "excluded" => 3,
        "dropped" => 4,
        _ => 5,
    };
    format!("{rank}-{status}")
}

fn join_counts(map: &BTreeMap<String, usize>) -> String {
    if map.is_empty() {
        return "(none)".to_owned();
    }
    map.iter()
        .map(|(key, count)| format!("{key}={count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn quantity(count: usize) -> String {
    count.to_string()
}

// ---------------------------------------------------------------------------
// Document frame
// ---------------------------------------------------------------------------

fn render_header(out: &mut String, data: &ExplorerData) {
    let pin = if data.workspace.git_commit.is_empty() {
        "<span class=\"muted\">not recorded</span>".to_owned()
    } else {
        format!("<code>{}</code>", escape_html(&data.workspace.git_commit))
    };
    let adapters = if data.workspace.adapters.is_empty() {
        "<span class=\"muted\">none recorded</span>".to_owned()
    } else {
        data.workspace
            .adapters
            .iter()
            .map(|adapter| escape_html(adapter))
            .collect::<Vec<_>>()
            .join(", ")
    };
    out.push_str("<header>\n<div class=\"wrap\">\n<div class=\"brand\">\n");
    out.push_str("<p class=\"eyebrow\">nasca report</p>\n<h1>Evidence explorer</h1>\n");
    out.push_str(
        "<p class=\"lede\">A self-contained, offline view of the workspace scorecard, \
         kept and dropped evidence, `$ref` edges, completeness, findings, requeues, \
         and probe runs. Nothing here is fetched from the network.</p>\n",
    );
    out.push_str("</div>\n");
    out.push_str("<dl class=\"workspace\">\n");
    out.push_str(&format!("<div><dt>Git pin</dt><dd>{pin}</dd></div>\n"));
    out.push_str(&format!(
        "<div><dt>Adapters</dt><dd>{adapters}</dd></div>\n"
    ));
    out.push_str(&format!(
        "<div><dt>Evidence rows</dt><dd>{}</dd></div>\n",
        data.rows.len()
    ));
    out.push_str(&format!(
        "<div><dt>Tasks</dt><dd>{}</dd></div>\n",
        data.tasks.len()
    ));
    out.push_str("</dl>\n");
    out.push_str(
        "<nav aria-label=\"Report sections\"><ul>\
         <li><a href=\"#summary\">Summary</a></li>\
         <li><a href=\"#coverage\">Coverage</a></li>\
         <li><a href=\"#evidence\">Evidence</a></li>\
         <li><a href=\"#tree\">Endpoint tree</a></li>\
         <li><a href=\"#completeness\">Completeness</a></li>\
         <li><a href=\"#findings\">Findings</a></li>\
         <li><a href=\"#hygiene\">Hygiene</a></li>\
         <li><a href=\"#probes\">Probes</a></li>\
         </ul></nav>\n",
    );
    out.push_str("</div>\n</header>\n");
}

fn render_footer(out: &mut String, data: &ExplorerData) {
    out.push_str("<footer>\n<div class=\"wrap\">\n");
    out.push_str(&format!(
        "<p>Generated by <strong>nasca {}</strong> from <code>.nasca/state.db</code>. \
         No generation timestamp is embedded, so the same workspace renders \
         byte-identical HTML.</p>\n",
        escape_html(&data.nasca_version)
    ));
    out.push_str(
        "<p class=\"muted\">Citations, file names, pointers, and descriptions are \
         workspace strings and are treated as untrusted: they are escaped in the \
         document and in the embedded JSON, and the detail panel renders them as text.</p>\n",
    );
    out.push_str("</div>\n</footer>\n");
}

// ---------------------------------------------------------------------------
// Summary dashboard
// ---------------------------------------------------------------------------

fn render_summary(out: &mut String, data: &ExplorerData, report: &Report) {
    let route = &report.route_coverage;
    let route_rate = Rate::from_counts(route.done, route.total);
    let schema = &report.schema_coverage;
    let schema_rate = Rate::from_counts(schema.done, schema.total);
    let drop = &report.drop_rate;
    let mix = &report.evidence_mix;
    let completeness = &report.completeness;
    let totals = &completeness.totals;
    let findings = report.type_mismatches.total + report.semantic_findings.total;
    let hygiene = &report.hygiene;
    let probes = &report.probes;
    let dependencies = &report.dependencies;

    out.push_str(
        "<section id=\"summary\" class=\"panel\" aria-labelledby=\"summary-title\">\n\
         <h2 id=\"summary-title\">Summary</h2>\n<ul class=\"cards\">\n",
    );
    card(
        out,
        "Route coverage",
        &format!("{}/{}", route.done, route.total),
        &format!(
            "{} documented · {} pending · {} claimed · {} excluded",
            percent(route_rate.basis_points),
            route.pending,
            route.claimed,
            route.excluded
        ),
        "#coverage",
    );
    card(
        out,
        "Schema coverage",
        &format!("{}/{}", schema.done, schema.total),
        &format!(
            "{} documented · {} reachable · {} parked",
            percent(schema_rate.basis_points),
            schema.reachable,
            schema.parked
        ),
        "#coverage",
    );
    card(
        out,
        "Drop rate",
        &format!("{}/{}", drop.dropped, drop.proposed),
        &format!(
            "{} dropped · {} kept",
            percent(drop.rate.basis_points),
            drop.kept
        ),
        "#coverage",
    );
    card(
        out,
        "Evidence mix",
        &mix.total.to_string(),
        &format!(
            "static {} · cited {} · inferred {} · observed {}",
            mix.static_count, mix.cited, mix.inferred, mix.observed
        ),
        "#coverage",
    );
    card(
        out,
        "Completeness",
        &format!("{}/{}", totals.known, totals.denominator),
        &format!(
            "{} documented · {} unknown · {} absent · {} n/a",
            percent(totals.documented_basis_points),
            totals.unknown,
            totals.absent,
            totals.not_applicable
        ),
        "#completeness",
    );
    card(
        out,
        "Findings",
        &findings.to_string(),
        &format!(
            "{} type mismatch · {} semantic",
            report.type_mismatches.total, report.semantic_findings.total
        ),
        "#findings",
    );
    card(
        out,
        "Hygiene requeues",
        &hygiene.requeue_tasks.to_string(),
        &format!(
            "{} pending · {} claimed · {} findings",
            hygiene.pending, hygiene.claimed, hygiene.hygiene_findings
        ),
        "#hygiene",
    );
    card(
        out,
        "Probe runs",
        &probes.runs.to_string(),
        &format!(
            "{} finished · {} unfinished",
            probes.finished, probes.unfinished
        ),
        "#probes",
    );
    card(
        out,
        "Dependency elements",
        &dependencies.elements.to_string(),
        &format!(
            "{} with · {} none · {} unknown · {} dependencies",
            dependencies.with_dependencies,
            dependencies.without_dependencies,
            dependencies.unknown,
            dependencies.total
        ),
        "#coverage",
    );
    out.push_str("</ul>\n");
    out.push_str(&format!(
        "<p class=\"muted\">{} kept and {} dropped elements are listed in the \
         <a href=\"#evidence\">evidence table</a>; {} tasks are grouped in the \
         <a href=\"#tree\">endpoint tree</a>.</p>\n",
        mix.total,
        drop.dropped,
        data.tasks.len()
    ));
    out.push_str("</section>\n");
}

fn card(out: &mut String, label: &str, value: &str, detail: &str, href: &str) {
    out.push_str(&format!(
        "<li class=\"card\"><a href=\"{}\"><span class=\"card-label\">{}</span>\
         <span class=\"card-value\">{}</span><span class=\"card-detail\">{}</span></a></li>\n",
        escape_html(href),
        escape_html(label),
        escape_html(value),
        escape_html(detail)
    ));
}

// ---------------------------------------------------------------------------
// Coverage and evidence mix
// ---------------------------------------------------------------------------

fn render_coverage(out: &mut String, report: &Report) {
    section_open(out, "coverage", "Coverage and evidence mix");
    out.push_str("<div class=\"grid\">\n");
    render_route_coverage(out, &report.route_coverage);
    render_schema_coverage(out, &report.schema_coverage);
    render_drop_rate(out, &report.drop_rate);
    render_evidence_mix(out, &report.evidence_mix);
    render_dependencies(out, &report.dependencies);
    out.push_str("</div>\n</section>\n");
}

fn render_route_coverage(out: &mut String, coverage: &RouteCoverage) {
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

fn render_schema_coverage(out: &mut String, coverage: &SchemaCoverage) {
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

fn render_drop_rate(out: &mut String, drop: &DropRate) {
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

fn render_evidence_mix(out: &mut String, mix: &EvidenceMix) {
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

fn render_dependencies(out: &mut String, dependencies: &DependencyStats) {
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

// ---------------------------------------------------------------------------
// Evidence explorer: filters, table, detail panel
// ---------------------------------------------------------------------------

fn render_evidence(out: &mut String, data: &ExplorerData) {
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

fn render_toolbar(out: &mut String, data: &ExplorerData) {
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

fn field_text(out: &mut String, label: &str, id: &str, kind: &str, placeholder: &str) {
    out.push_str(&format!(
        "<div class=\"field\"><label for=\"{id}\">{}</label>\
         <input id=\"{id}\" type=\"{kind}\" placeholder=\"{}\"></div>\n",
        escape_html(label),
        escape_html(placeholder)
    ));
}

fn field_select(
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

fn field_select_map(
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

fn render_evidence_row(out: &mut String, data: &ExplorerData, row: &EvidenceRow, order: usize) {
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

fn render_detail_panel(out: &mut String) {
    out.push_str(
        "<section id=\"detail\" class=\"detail\" aria-labelledby=\"detail-title\" hidden>\n\
         <div class=\"detail-head\">\
         <h2 id=\"detail-title\" tabindex=\"-1\">Element details</h2>\
         <button type=\"button\" id=\"detail-close\" class=\"secondary\">Close</button>\
         </div>\n<div id=\"detail-body\"></div>\n</section>\n",
    );
}

// ---------------------------------------------------------------------------
// Endpoint tree
// ---------------------------------------------------------------------------

fn render_tree(out: &mut String, data: &ExplorerData) {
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

fn render_tree_group(out: &mut String, kind: &str, tasks: &[&TaskNode], open: bool) {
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

// ---------------------------------------------------------------------------
// Completeness
// ---------------------------------------------------------------------------

fn render_completeness(out: &mut String, completeness: &CompletenessReport) {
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

fn render_tally(out: &mut String, tally: &CompletenessTally) {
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

fn render_completeness_row(out: &mut String, row: &CompletenessRow) {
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

// ---------------------------------------------------------------------------
// Findings
// ---------------------------------------------------------------------------

fn render_findings(out: &mut String, report: &Report) {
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

fn filter_button(pointer: &str) -> String {
    if pointer.is_empty() {
        return "<span class=\"muted\">-</span>".to_owned();
    }
    format!(
        "<button type=\"button\" class=\"linkish\" data-filter-pointer=\"{}\">Filter evidence</button>",
        escape_html(pointer)
    )
}

// ---------------------------------------------------------------------------
// Hygiene requeues
// ---------------------------------------------------------------------------

fn render_hygiene(out: &mut String, data: &ExplorerData) {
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

fn render_requeue_row(out: &mut String, task: &TaskNode, requeue: Option<&RequeueExplanation>) {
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

// ---------------------------------------------------------------------------
// Probes
// ---------------------------------------------------------------------------

fn render_probes(out: &mut String, report: &Report) {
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

// ---------------------------------------------------------------------------
// Shared table helpers
// ---------------------------------------------------------------------------

fn section_open(out: &mut String, id: &str, title: &str) {
    out.push_str(&format!(
        "<section id=\"{}\" class=\"panel\" aria-labelledby=\"{}-title\">\n\
         <h2 id=\"{}-title\">{}</h2>\n",
        escape_html(id),
        escape_html(id),
        escape_html(id),
        escape_html(title)
    ));
}

fn kv_table(out: &mut String, caption: &str, rows: &[(&str, String)]) {
    out.push_str(&format!(
        "<table class=\"kv\"><caption>{}</caption>\
         <thead><tr><th scope=\"col\">Metric</th><th scope=\"col\">Value</th></tr></thead><tbody>",
        escape_html(caption)
    ));
    for (label, value) in rows {
        out.push_str(&format!(
            "<tr><th scope=\"row\">{}</th><td>{}</td></tr>",
            escape_html(label),
            escape_html(value)
        ));
    }
    out.push_str("</tbody></table>");
}

fn map_table(out: &mut String, caption: &str, map: &BTreeMap<String, usize>) {
    out.push_str(&format!(
        "<table class=\"kv\"><caption>{}</caption>\
         <thead><tr><th scope=\"col\">Value</th><th scope=\"col\">Count</th></tr></thead><tbody>",
        escape_html(caption)
    ));
    if map.is_empty() {
        out.push_str("<tr><td colspan=\"2\" class=\"muted\">(none)</td></tr>");
    } else {
        for (key, count) in map {
            out.push_str(&format!(
                "<tr><th scope=\"row\">{}</th><td>{count}</td></tr>",
                escape_html(key)
            ));
        }
    }
    out.push_str("</tbody></table>");
}

// ---------------------------------------------------------------------------
// Static assets
// ---------------------------------------------------------------------------

const STYLE: &str = r##"
:root {
  color-scheme: light dark;
  --bg: #fbfbf8;
  --surface: #ffffff;
  --surface-2: #f1f0ea;
  --fg: #1d1d1b;
  --muted: #65655d;
  --border: #d8d6cc;
  --accent: #2f6f4f;
  --accent-2: #1f5d8a;
  --radius: 10px;
  --mono: ui-monospace, SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace;
  --ok-bg: #e5f3eb; --ok-fg: #1d5535; --ok-border: #8dbfa3;
  --info-bg: #e6eff8; --info-fg: #1b4a72; --info-border: #92b6d8;
  --warn-bg: #fbf0d9; --warn-fg: #6b4a05; --warn-border: #d6b36a;
  --note-bg: #efe9f7; --note-fg: #4a3268; --note-border: #b6a3d4;
  --bad-bg: #fbe7e7; --bad-fg: #7c2222; --bad-border: #d69b9b;
  --neutral-bg: #eeeeea; --neutral-fg: #4c4c45; --neutral-border: #bdbcb2;
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #141412;
    --surface: #1c1c19;
    --surface-2: #262622;
    --fg: #ecebe3;
    --muted: #a5a49b;
    --border: #3a3a33;
    --accent: #7cc39d;
    --accent-2: #8fc0e4;
    --ok-bg: #173226; --ok-fg: #a9e2c1; --ok-border: #356b4d;
    --info-bg: #172b3d; --info-fg: #a9cbe8; --info-border: #335673;
    --warn-bg: #33270f; --warn-fg: #e9c684; --warn-border: #6f5726;
    --note-bg: #271f33; --note-fg: #cdb9e8; --note-border: #55406f;
    --bad-bg: #351a1a; --bad-fg: #eda2a2; --bad-border: #713838;
    --neutral-bg: #2a2a25; --neutral-fg: #c9c8bf; --neutral-border: #4c4b42;
  }
}
* { box-sizing: border-box; }
html { scroll-behavior: smooth; }
body {
  margin: 0;
  background: var(--bg);
  color: var(--fg);
  font-family: ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, Helvetica, Arial, sans-serif;
  line-height: 1.5;
}
@media (prefers-reduced-motion: reduce) { html { scroll-behavior: auto; } }
a { color: var(--accent-2); }
code, .mono, pre { font-family: var(--mono); }
code { font-size: .88em; overflow-wrap: anywhere; }
:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
[hidden] { display: none !important; }
.skip-link {
  position: absolute; left: -999px; top: 0; padding: .5rem .8rem;
  background: var(--surface); border: 1px solid var(--accent); z-index: 10;
}
.skip-link:focus { left: .5rem; top: .5rem; }
.wrap { max-width: 118ch; margin: 0 auto; padding: 0 1rem; }
header {
  border-bottom: 1px solid var(--border);
  background: linear-gradient(180deg, var(--surface-2), var(--bg));
  padding: 1.2rem 0 .8rem;
}
.brand h1 { margin: .15rem 0 .3rem; font-size: clamp(1.7rem, 4vw, 2.5rem); letter-spacing: -.02em; }
.eyebrow { margin: 0; text-transform: uppercase; letter-spacing: .14em; font-size: .72rem; color: var(--muted); }
.lede { max-width: 78ch; color: var(--muted); margin: .2rem 0 .8rem; }
.workspace {
  display: grid; grid-template-columns: repeat(auto-fit, minmax(12rem, 1fr));
  gap: .4rem .9rem; margin: .6rem 0; padding: .6rem 0;
  border-top: 1px solid var(--border); border-bottom: 1px solid var(--border);
}
.workspace div { min-width: 0; }
.workspace dt { font-size: .72rem; text-transform: uppercase; letter-spacing: .08em; color: var(--muted); }
.workspace dd { margin: 0; overflow-wrap: anywhere; }
nav[aria-label="Report sections"] ul { display: flex; flex-wrap: wrap; gap: .35rem; list-style: none; padding: 0; margin: .5rem 0 0; }
nav[aria-label="Report sections"] a {
  display: inline-block; padding: .15rem .55rem; border: 1px solid var(--border);
  border-radius: 999px; text-decoration: none; font-size: .82rem; color: var(--fg);
}
nav[aria-label="Report sections"] a:hover { border-color: var(--accent); }
main { max-width: 118ch; margin: 0 auto; padding: 1rem; }
.panel { margin: 2rem 0; }
h2 { font-size: 1.35rem; margin: 0 0 .6rem; padding-bottom: .3rem; border-bottom: 1px solid var(--border); }
h3 { font-size: 1rem; margin: .2rem 0 .5rem; }
.cards {
  list-style: none; padding: 0; margin: 1rem 0;
  display: grid; grid-template-columns: repeat(auto-fit, minmax(13rem, 1fr)); gap: .7rem;
}
.card a {
  display: flex; flex-direction: column; gap: .15rem; height: 100%;
  padding: .75rem .9rem; text-decoration: none; color: inherit;
  background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius);
}
.card a:hover { border-color: var(--accent); }
.card-label { font-size: .72rem; letter-spacing: .08em; text-transform: uppercase; color: var(--muted); }
.card-value { font-size: 1.5rem; font-weight: 650; font-variant-numeric: tabular-nums; }
.card-detail { font-size: .8rem; color: var(--muted); }
.grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(19rem, 1fr)); gap: .8rem; }
.subpanel {
  background: var(--surface); border: 1px solid var(--border);
  border-radius: var(--radius); padding: .7rem .9rem; min-width: 0;
}
.table-wrap { overflow-x: auto; border: 1px solid var(--border); border-radius: var(--radius); margin: .4rem 0; }
table { border-collapse: collapse; width: 100%; font-size: .87rem; }
caption { text-align: left; padding: .55rem .7rem; color: var(--muted); }
th, td { padding: .38rem .55rem; border-bottom: 1px solid var(--border); text-align: left; vertical-align: top; }
thead th { position: sticky; top: 0; background: var(--surface-2); z-index: 1; white-space: nowrap; }
tbody tr:last-child th, tbody tr:last-child td { border-bottom: 0; }
tbody tr:nth-child(even) { background: color-mix(in srgb, var(--surface-2) 55%, transparent); }
table.kv th[scope="row"] { font-weight: 500; }
th button { all: unset; cursor: pointer; font-weight: 650; }
th button:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
th[aria-sort="ascending"] button::after { content: " \25B2"; font-size: .68em; }
th[aria-sort="descending"] button::after { content: " \25BC"; font-size: .68em; }
.badge {
  display: inline-block; padding: .02rem .45rem; border-radius: 999px;
  border: 1px solid var(--neutral-border); background: var(--neutral-bg); color: var(--neutral-fg);
  font-size: .74rem; font-weight: 600; white-space: nowrap;
}
.grade-static { background: var(--ok-bg); color: var(--ok-fg); border-color: var(--ok-border); }
.grade-cited { background: var(--info-bg); color: var(--info-fg); border-color: var(--info-border); }
.grade-inferred { background: var(--warn-bg); color: var(--warn-fg); border-color: var(--warn-border); }
.grade-observed { background: var(--note-bg); color: var(--note-fg); border-color: var(--note-border); }
.grade-dropped, .status-dropped { background: var(--bad-bg); color: var(--bad-fg); border-color: var(--bad-border); }
.grade-unknown { background: var(--neutral-bg); color: var(--neutral-fg); }
.status-done, .status-known { background: var(--ok-bg); color: var(--ok-fg); border-color: var(--ok-border); }
.status-claimed, .status-unknown { background: var(--info-bg); color: var(--info-fg); border-color: var(--info-border); }
.status-pending, .status-absent { background: var(--warn-bg); color: var(--warn-fg); border-color: var(--warn-border); }
.status-excluded, .status-not-applicable { background: var(--neutral-bg); color: var(--neutral-fg); }
.toolbar {
  display: grid; grid-template-columns: repeat(auto-fit, minmax(11rem, 1fr));
  gap: .55rem; align-items: end; margin: 1rem 0 .4rem;
}
.field { display: flex; flex-direction: column; gap: .2rem; min-width: 0; }
.field label, .field .label { font-size: .76rem; color: var(--muted); }
input, select, button { font: inherit; }
input, select {
  width: 100%; padding: .38rem .5rem; color: var(--fg);
  background: var(--surface); border: 1px solid var(--border); border-radius: 6px;
}
button { cursor: pointer; }
button.secondary {
  padding: .4rem .65rem; color: var(--fg); background: var(--surface-2);
  border: 1px solid var(--border); border-radius: 6px;
}
button.secondary:hover { border-color: var(--accent); }
button.linkish {
  all: unset; color: var(--accent-2); text-decoration: underline;
  cursor: pointer; font-size: .84rem;
}
button.linkish:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
.detail {
  margin-top: 1rem; padding: 1rem; background: var(--surface);
  border: 1px solid var(--accent); border-radius: var(--radius);
}
.detail-head { display: flex; justify-content: space-between; align-items: start; gap: 1rem; }
.detail h2 { border: 0; margin: 0; font-size: 1.1rem; overflow-wrap: anywhere; }
.detail h3 { margin: 1rem 0 .3rem; font-size: .95rem; }
.detail dl { display: grid; grid-template-columns: max-content 1fr; gap: .15rem .8rem; margin: .3rem 0; }
.detail dt { color: var(--muted); font-size: .8rem; }
.detail dd { margin: 0; overflow-wrap: anywhere; }
.detail details { border-left: 2px solid var(--border); padding-left: .6rem; margin: .4rem 0; }
.detail summary { cursor: pointer; }
.detail-item > summary { display: flex; flex-wrap: wrap; gap: .3rem; align-items: center; }
pre {
  margin: .3rem 0; padding: .5rem .65rem; overflow: auto;
  background: var(--surface-2); border-radius: 6px; font-size: .8rem;
}
.muted { color: var(--muted); }
.chips { display: flex; flex-wrap: wrap; gap: .3rem; list-style: none; padding: 0; margin: .3rem 0; }
.tree { padding-left: .75rem; }
.tree-kind, .tree-task { margin: .25rem 0; }
.tree summary { padding: .15rem 0; }
.tree-kind > summary { font-weight: 650; }
.tree-kind { border-left: 3px solid var(--accent); padding-left: .6rem; }
.tree-task { border-left: 2px solid var(--border); padding-left: .6rem; }
.task-id { font-family: var(--mono); font-size: .86rem; overflow-wrap: anywhere; }
.tree-body { padding: .2rem 0 .4rem .8rem; }
footer { border-top: 1px solid var(--border); margin-top: 2rem; padding: 1rem 0 2rem; color: var(--muted); font-size: .86rem; }
@media (max-width: 700px) {
  .toolbar { grid-template-columns: 1fr; }
  .detail dl { grid-template-columns: 1fr; }
  th, td { padding: .32rem .4rem; }
  main { padding: .6rem; }
}
@media print {
  .toolbar, .skip-link, .detail button, nav[aria-label="Report sections"] { display: none; }
  body { background: #fff; color: #000; }
  .table-wrap { overflow: visible; }
  details { display: block; }
  .card a, .subpanel, .detail { break-inside: avoid; }
}
"##;

const SCRIPT: &str = r##"
(() => {
  'use strict';
  const dataNode = document.getElementById('nasca-data');
  if (!dataNode) return;
  let DATA;
  try { DATA = JSON.parse(dataNode.textContent); } catch (error) { return; }
  const table = document.getElementById('evidence-table');
  if (!table) return;
  const tbody = table.tBodies[0];
  const rows = Array.prototype.slice.call(tbody.rows);
  const search = document.getElementById('filter-search');
  const pathFilter = document.getElementById('filter-path');
  const grade = document.getElementById('filter-grade');
  const kind = document.getElementById('filter-kind');
  const task = document.getElementById('filter-task');
  const status = document.getElementById('filter-status');
  const reset = document.getElementById('filter-reset');
  const count = document.getElementById('evidence-count');
  const detail = document.getElementById('detail');
  const detailTitle = document.getElementById('detail-title');
  const detailBody = document.getElementById('detail-body');
  const detailClose = document.getElementById('detail-close');
  const headers = Array.prototype.slice.call(table.querySelectorAll('th[data-sort]'));
  let lastTrigger = null;

  function text(value) { return value == null ? '' : String(value); }

  function el(tag, className, content) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (content != null) node.textContent = text(content);
    return node;
  }

  function add(parent, tag, className, content) {
    const node = el(tag, className, content);
    parent.appendChild(node);
    return node;
  }

  function slug(value) {
    return text(value).toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '');
  }

  function matches(row, key, value) {
    if (!value) return true;
    return (row.getAttribute('data-' + key) || '') === value;
  }

  function applyFilters() {
    const query = search ? search.value.trim().toLowerCase() : '';
    const pathQuery = pathFilter ? pathFilter.value.trim().toLowerCase() : '';
    const gradeValue = grade ? grade.value : '';
    const kindValue = kind ? kind.value : '';
    const taskValue = task ? task.value : '';
    const statusValue = status ? status.value : '';
    let visible = 0;
    rows.forEach((row) => {
      const haystack = (row.getAttribute('data-search') || '').toLowerCase();
      const pathHaystack = (
        (row.getAttribute('data-pointer') || '') + ' ' +
        (row.getAttribute('data-citation') || '')
      ).toLowerCase();
      const show =
        (!query || haystack.indexOf(query) !== -1) &&
        (!pathQuery || pathHaystack.indexOf(pathQuery) !== -1) &&
        matches(row, 'grade', gradeValue) &&
        matches(row, 'kind', kindValue) &&
        matches(row, 'task', taskValue) &&
        matches(row, 'status', statusValue);
      row.hidden = !show;
      if (show) visible += 1;
    });
    if (count) count.textContent = visible + ' of ' + rows.length + ' evidence rows shown';
  }

  [search, pathFilter, grade, kind, task, status].forEach((control) => {
    if (control) control.addEventListener('input', applyFilters);
  });
  if (reset) {
    reset.addEventListener('click', () => {
      [search, pathFilter, grade, kind, task, status].forEach((control) => {
        if (control) control.value = '';
      });
      applyFilters();
      if (search) search.focus();
    });
  }

  function sortBy(header) {
    const key = header.getAttribute('data-sort');
    const descending = header.getAttribute('aria-sort') === 'ascending';
    headers.forEach((other) => other.setAttribute('aria-sort', 'none'));
    header.setAttribute('aria-sort', descending ? 'descending' : 'ascending');
    const attribute = 'data-sort-' + key;
    const sorted = rows.slice().sort((left, right) => {
      const a = left.getAttribute(attribute) || '';
      const b = right.getAttribute(attribute) || '';
      if (a < b) return descending ? 1 : -1;
      if (a > b) return descending ? -1 : 1;
      return Number(left.getAttribute('data-order') || 0) - Number(right.getAttribute('data-order') || 0);
    });
    sorted.forEach((row) => tbody.appendChild(row));
  }

  headers.forEach((header) => {
    const button = header.querySelector('button');
    if (button) button.addEventListener('click', () => sortBy(header));
  });

  function definitionList(entries) {
    const list = document.createElement('dl');
    entries.forEach((entry) => {
      if (entry[1] == null || entry[1] === '') return;
      list.appendChild(el('dt', null, entry[0]));
      list.appendChild(el('dd', null, entry[1]));
    });
    return list;
  }

  function chip(label, className) {
    return el('span', 'badge ' + (className || ''), label);
  }

  function section(title) {
    const node = document.createElement('section');
    add(node, 'h3', null, title);
    return node;
  }

  function detailsFor(pointer, summaryContent) {
    const wrapper = document.createElement('details');
    wrapper.className = 'detail-item';
    const summary = document.createElement('summary');
    summary.appendChild(el('span', 'mono', pointer));
    (summaryContent || []).forEach((node) => summary.appendChild(node));
    wrapper.appendChild(summary);
    return wrapper;
  }

  function navigateTo(pointer) {
    if (!search) return;
    search.value = pointer;
    [pathFilter, grade, kind, task, status].forEach((control) => {
      if (control) control.value = '';
    });
    applyFilters();
    let row = rows.find((candidate) => !candidate.hidden && candidate.getAttribute('data-pointer') === pointer);
    if (!row) row = rows.find((candidate) => !candidate.hidden);
    if (row) openDetail(row, null);
    const evidence = document.getElementById('evidence');
    if (evidence) evidence.scrollIntoView({ block: 'start' });
  }

  function refLinks(pointer) {
    const wrapper = document.createElement('div');
    const edges = (DATA.refs || []).filter((edge) =>
      edge.from === pointer ||
      edge.to === pointer ||
      (pointer && edge.from.indexOf(pointer + '/') === 0)
    );
    if (edges.length === 0) return wrapper;
    add(wrapper, 'h3', null, '$ref navigation');
    const list = document.createElement('ul');
    list.className = 'chips';
    edges.forEach((edge) => {
      const outgoing = edge.from === pointer || (pointer && edge.from.indexOf(pointer + '/') === 0);
      const target = outgoing ? edge.to : edge.from;
      const item = document.createElement('li');
      const button = el('button', 'linkish', (outgoing ? 'to ' : 'from ') + target + ' (' + edge.label + ')');
      button.type = 'button';
      button.addEventListener('click', () => navigateTo(target));
      item.appendChild(button);
      list.appendChild(item);
    });
    wrapper.appendChild(list);
    return wrapper;
  }

  function taskById(id) {
    return (DATA.tasks || []).find((candidate) => candidate.id === id) || null;
  }

  function rowRecord(row) {
    const id = row.getAttribute('data-row');
    return (DATA.rows || []).find((candidate) => candidate.id === id) || null;
  }

  function renderTask(task) {
    const wrapper = section('Task');
    wrapper.appendChild(definitionList([
      ['Task id', task.id],
      ['Kind', task.kind],
      ['Target', task.target_key],
      ['Status', task.status],
      ...(task.claim_id || task.claimed_at
        ? [
            ['Claim', task.claim_id],
            ['Claimed at', task.claimed_at],
            ['Lease TTL (s)', task.lease_secs],
            ['Lease expires', task.lease_expires_at],
          ]
        : []),
      ['Transport', task.transport],
      ['Discovery', task.discovery_source],
      ['Reason', task.reason],
      ['Kept elements', task.kept],
      ['Dropped elements', task.dropped],
      ['Grades', Object.keys(task.grades || {}).map((key) => key + ' \u00d7' + task.grades[key]).join(', ')]
    ]));
    return wrapper;
  }

  function renderRequeue(requeue) {
    const wrapper = section('Requeue chain');
    wrapper.appendChild(definitionList([
      ['Task id', requeue.task_id],
      ['Status', requeue.status],
      ['Reason', requeue.reason],
      ['Canonical task', requeue.canonical_task_id],
      ['Pointer', requeue.pointer],
      ['Element kind', requeue.element_kind],
      ['Expected', requeue.expected],
      ['Observed', requeue.observed],
      ['HTTP status', requeue.http_status],
      ['Hygiene finding', requeue.hygiene_finding],
      ['Dependency reason', requeue.dependency_reason],
      ['Chain', (requeue.chain || []).join(' -> ')]
    ]));
    return wrapper;
  }

  function appendCitation(parent, record) {
    if (!record.file) return;
    add(parent, 'p', 'mono', record.file + ':' + record.start_line + '-' + record.end_line);
    if (record.snippet) {
      const pre = document.createElement('pre');
      const code = document.createElement('code');
      code.textContent = record.snippet;
      pre.appendChild(code);
      parent.appendChild(pre);
    }
  }

  function renderCitation(record) {
    if (!record.file) return null;
    const wrapper = section('Citation');
    appendCitation(wrapper, record);
    return wrapper;
  }

  function renderDependencies(record) {
    if ((!record.depends_on || !record.depends_on.length) && record.dependency_status !== 'unknown') {
      return null;
    }
    const wrapper = section('Dependencies');
    (record.depends_on || []).forEach((dependency) => {
      const span = dependency.start_line ? ':' + dependency.start_line + '-' + dependency.end_line : '';
      const item = detailsFor(dependency.file + span, [
        chip(dependency.kind, ''),
        chip(dependency.name || '-', '')
      ]);
      if (dependency.snippet) {
        const pre = document.createElement('pre');
        const code = document.createElement('code');
        code.textContent = dependency.snippet;
        pre.appendChild(code);
        item.appendChild(pre);
      }
      wrapper.appendChild(item);
    });
    if (record.dependency_status === 'unknown') {
      add(wrapper, 'p', 'muted', 'Dependency set unknown (task metadata was incomplete; an empty set is not proof of none).');
    }
    return wrapper;
  }

  function renderObservedRuns(record) {
    if (!record.observed_runs || !record.observed_runs.length) return null;
    const wrapper = section('Probe runs');
    record.observed_runs.forEach((run) => {
      const item = detailsFor(run.base_url, [
        chip('run ' + (run.probe_run_id == null ? '-' : run.probe_run_id), ''),
        chip(run.started_at, ''),
        chip(run.finished_at || 'unfinished', '')
      ]);
      const list = document.createElement('ul');
      (run.steps || []).forEach((step) => list.appendChild(el('li', 'muted', step)));
      item.appendChild(list);
      wrapper.appendChild(item);
    });
    return wrapper;
  }

  function renderDrops(pointer) {
    const drops = (DATA.rows || []).filter((row) =>
      row.source === 'dropped' && row.pointer === pointer
    );
    if (!drops.length) return null;
    const wrapper = section('Drops');
    drops.forEach((drop) => {
      const item = detailsFor(drop.pointer, [
        chip(drop.drop_reason || 'dropped', 'grade-dropped'),
        chip(drop.element_kind, ''),
        chip(drop.task_id, '')
      ]);
      item.open = true;
      appendCitation(item, drop);
      wrapper.appendChild(item);
    });
    return wrapper;
  }

  function renderFindings(taskId, pointer) {
    const semantic = (((DATA.summary || {}).semantic_findings || {}).examples) || [];
    const mismatches = (((DATA.summary || {}).type_mismatches || {}).examples) || [];
    const findings = [];
    semantic.forEach((finding) => {
      if (finding.pointer === pointer || finding.task_id === taskId) {
        findings.push({
          source: 'semantic',
          kind: finding.kind,
          pointer: finding.pointer,
          detail: finding.detail,
          expected: finding.expected,
          observed: finding.observed
        });
      }
    });
    mismatches.forEach((mismatch) => {
      if (mismatch.pointer === pointer || (mismatch.schema && taskId === 'schema:' + mismatch.schema)) {
        findings.push({
          source: 'type-mismatch',
          kind: 'type/required',
          pointer: mismatch.pointer,
          detail: 'source ' + (mismatch.source_type || '-') + ' / drafted ' + (mismatch.drafted_type || '-'),
          expected: mismatch.source_type,
          observed: mismatch.drafted_type
        });
      }
    });
    if (!findings.length) return null;
    const wrapper = section('Findings');
    findings.forEach((finding) => {
      const item = detailsFor(finding.pointer, [
        chip(finding.source, ''),
        chip(finding.kind, '')
      ]);
      item.open = finding.pointer === pointer;
      add(item, 'p', 'muted', finding.detail);
      if (finding.expected || finding.observed) {
        add(item, 'p', 'muted', 'expected: ' + (finding.expected || '-') + ' observed: ' + (finding.observed || '-'));
      }
      wrapper.appendChild(item);
    });
    return wrapper;
  }

  function renderRequeues(taskId, pointer) {
    const matches = (DATA.requeues || []).filter((requeue) =>
      requeue.canonical_task_id === taskId ||
      requeue.task_id === taskId ||
      (pointer && requeue.pointer === pointer)
    );
    if (!matches.length) return null;
    const wrapper = section('Requeue provenance');
    matches.forEach((requeue) => {
      const item = detailsFor(requeue.task_id, [
        chip(requeue.reason, ''),
        chip(requeue.status, 'status-' + slug(requeue.status))
      ]);
      item.open = true;
      item.appendChild(renderRequeue(requeue));
      wrapper.appendChild(item);
    });
    return wrapper;
  }

  function renderCompleteness(taskId, pointer) {
    const at = (row) => Boolean(pointer) && (row.stored_pointer || row.pointer) === pointer;
    const rows = (((DATA.summary || {}).completeness || {}).rows) || [];
    const matches = rows.filter((row) =>
      row.subject === taskId || at(row)
    );
    if (!matches.length) return null;
    const wrapper = section('Completeness');
    matches.forEach((row) => {
      const item = detailsFor(row.capability, [
        chip(row.status, 'status-' + slug(row.status))
      ]);
      if (at(row)) item.open = true;
      if (row.reason) add(item, 'p', 'muted', row.reason);
      if (row.pointer) add(item, 'p', 'mono', row.pointer);
      wrapper.appendChild(item);
    });
    return wrapper;
  }

  function renderDescription(pointer) {
    const description = (DATA.descriptions || {})[pointer];
    if (!description) return null;
    const wrapper = section('Description');
    add(wrapper, 'p', null, description);
    return wrapper;
  }

  function openDetail(row, trigger) {
    if (!detail) return;
    lastTrigger = trigger || null;
    const record = rowRecord(row) || {};
    const pointer = row.getAttribute('data-pointer') || '';
    const taskId = row.getAttribute('data-task') || '';
    detail.hidden = false;
    if (detailTitle) {
      detailTitle.textContent = pointer || 'Element details';
      detailTitle.focus();
    }
    if (!detailBody) return;
    while (detailBody.firstChild) detailBody.removeChild(detailBody.firstChild);
    detailBody.appendChild(definitionList([
      ['Task', taskId],
      ['Pointer', pointer],
      ['Element kind', record.element_kind],
      ['Grade', record.grade],
      ['Stage', record.stage],
      ['Status', record.status],
      ['Verification', record.verification],
      ['Drop reason', record.drop_reason]
    ]));
    const task = taskById(taskId);
    if (task) detailBody.appendChild(renderTask(task));
    [
      renderDescription(pointer),
      record.source === 'dropped' ? null : renderCitation(record),
      renderDependencies(record),
      renderObservedRuns(record),
      refLinks(pointer),
      renderDrops(pointer),
      renderFindings(taskId, pointer),
      renderRequeues(taskId, pointer),
      renderCompleteness(taskId, pointer)
    ].forEach((node) => {
      if (node) detailBody.appendChild(node);
    });
  }

  Array.prototype.slice.call(document.querySelectorAll('[data-detail]')).forEach((button) => {
    button.addEventListener('click', () => {
      const id = button.getAttribute('data-detail');
      const row = rows.find((candidate) => candidate.getAttribute('data-row') === id);
      if (row) openDetail(row, button);
    });
  });

  function closeDetail() {
    if (detail) detail.hidden = true;
    if (lastTrigger) lastTrigger.focus();
    else if (search) search.focus();
  }

  if (detailClose) {
    detailClose.addEventListener('click', closeDetail);
  }

  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && detail && !detail.hidden) closeDetail();
  });

  Array.prototype.slice.call(document.querySelectorAll('[data-filter-task]')).forEach((button) => {
    button.addEventListener('click', () => {
      if (!task) return;
      task.value = button.getAttribute('data-filter-task');
      [search, pathFilter, grade, kind, status].forEach((control) => { if (control) control.value = ''; });
      applyFilters();
      const evidence = document.getElementById('evidence');
      if (evidence) evidence.scrollIntoView({ block: 'start' });
    });
  });

  Array.prototype.slice.call(document.querySelectorAll('[data-filter-pointer]')).forEach((button) => {
    button.addEventListener('click', () => navigateTo(button.getAttribute('data-filter-pointer')));
  });

  applyFilters();
})();
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn escape_html_covers_every_markup_character() {
        assert_eq!(
            escape_html("<script>alert('x' & \"y\")</script>"),
            "&lt;script&gt;alert(&#39;x&#39; &amp; &quot;y&quot;)&lt;/script&gt;"
        );
    }

    #[test]
    fn embedded_json_cannot_close_the_data_script() {
        let payload = "</script><script>alert(1)</script><!-- \u{2028} & \u{2029}";
        let json = embed_json(&json!({
            "pointer": payload,
            "file": "src/<img src=x onerror=alert(1)>.rs",
        }))
        .expect("embed");
        assert!(!json.contains("</script"), "{json}");
        assert!(!json.contains("<script"), "{json}");
        assert!(!json.contains("<!--"), "{json}");
        assert!(!json.contains('\u{2028}'), "{json}");
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
        assert_eq!(parsed["pointer"], json!(payload));
    }

    #[test]
    fn percent_formats_basis_points() {
        assert_eq!(percent(0), "0.00%");
        assert_eq!(percent(30), "0.30%");
        assert_eq!(percent(7778), "77.78%");
        assert_eq!(percent(10_000), "100.00%");
    }

    #[test]
    fn pointer_tokens_are_escaped_by_the_shared_helper() {
        assert_eq!(crate::io::pointer::escape_token("a/b~c"), "a~1b~0c");
    }

    #[test]
    fn inline_script_never_assigns_markup_or_evaluates_strings() {
        for sink in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
            "eval(",
            "new Function",
        ] {
            assert!(!SCRIPT.contains(sink), "inline script uses {sink}");
        }
    }

    #[test]
    fn static_assets_have_no_external_references() {
        for asset in [STYLE, SCRIPT] {
            for forbidden in ["@import", "url(", "http://", "https://", "src=", "href="] {
                assert!(
                    !asset.contains(forbidden),
                    "static asset contains {forbidden:?}"
                );
            }
        }
    }
}
