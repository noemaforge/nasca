//! HTML escaping, formatting helpers, page chrome, summary cards, and table helpers.

use super::*;

/// Escape a string for HTML text and double-quoted attribute values.
pub(super) fn escape_html(value: &str) -> String {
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
pub(super) fn embed_json<T: Serialize>(value: &T) -> Result<String, serde_json::Error> {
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
pub(super) fn percent(basis_points: u32) -> String {
    format!("{}.{:02}%", basis_points / 100, basis_points % 100)
}

/// Lowercase CSS-class-safe spelling of a stored value.
pub(super) fn slug(value: &str) -> String {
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
pub(super) fn grade_sort_key(grade: &str) -> String {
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
pub(super) fn status_sort_key(status: &str) -> String {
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

pub(super) fn join_counts(map: &BTreeMap<String, usize>) -> String {
    if map.is_empty() {
        return "(none)".to_owned();
    }
    map.iter()
        .map(|(key, count)| format!("{key}={count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn quantity(count: usize) -> String {
    count.to_string()
}

pub(super) fn render_header(out: &mut String, data: &ExplorerData) {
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

pub(super) fn render_footer(out: &mut String, data: &ExplorerData) {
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

pub(super) fn render_summary(out: &mut String, data: &ExplorerData, report: &Report) {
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

pub(super) fn card(out: &mut String, label: &str, value: &str, detail: &str, href: &str) {
    out.push_str(&format!(
        "<li class=\"card\"><a href=\"{}\"><span class=\"card-label\">{}</span>\
         <span class=\"card-value\">{}</span><span class=\"card-detail\">{}</span></a></li>\n",
        escape_html(href),
        escape_html(label),
        escape_html(value),
        escape_html(detail)
    ));
}

pub(super) fn section_open(out: &mut String, id: &str, title: &str) {
    out.push_str(&format!(
        "<section id=\"{}\" class=\"panel\" aria-labelledby=\"{}-title\">\n\
         <h2 id=\"{}-title\">{}</h2>\n",
        escape_html(id),
        escape_html(id),
        escape_html(id),
        escape_html(title)
    ));
}

pub(super) fn kv_table(out: &mut String, caption: &str, rows: &[(&str, String)]) {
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

pub(super) fn map_table(out: &mut String, caption: &str, map: &BTreeMap<String, usize>) {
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
