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

mod assets;
mod chrome;
mod evidence;
mod sections;

use assets::*;
use chrome::*;
use evidence::*;
use sections::*;

#[cfg(test)]
mod tests;
