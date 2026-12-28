use std::collections::{BTreeMap, BTreeSet};

use crate::core::discovery::Method;
use crate::core::fragment::SchemaFragment;
use crate::core::gap_summary::rebase;
use crate::core::path_template::normalize_path_template;
use crate::io::pointer::flatten_schema_fragment;
use crate::io::store::ProbeRun;

use super::types::{CompletenessReport, CompletenessRow, CompletenessStatus, CompletenessTally};

/// One executed probe step's stored outcome.
#[derive(Debug, Clone, Default)]
pub(super) struct ProbeStep {
    status: Option<u16>,
    status_matched: bool,
    error: Option<String>,
}

impl ProbeStep {
    /// A step confirms the operation only when it got a response, matched
    /// the expected status, and recorded no error.
    fn confirmed(&self) -> bool {
        self.status.is_some() && self.status_matched && self.error.is_none()
    }
}

/// Coverage of one route by the stored probe runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProbeCoverage {
    /// No probe run exists at all.
    NotRun,
    /// Probe runs exist but no step targeted this route.
    NotCovered,
    /// At least one covering step got a matching response without error.
    Confirmed,
    /// Covering steps exist but none succeeded.
    Failed,
}

/// Bounded index of route fields a schema is referenced from, plus probe steps.
#[derive(Default)]
pub(super) struct ProbeIndex {
    runs: usize,
    pub(super) has_summary: bool,
    steps: BTreeMap<(String, String), Vec<ProbeStep>>,
}

impl ProbeIndex {
    pub(super) fn from_runs(runs: &[ProbeRun]) -> Self {
        let mut index = Self::default();
        for run in runs {
            index.runs += 1;
            let Some(raw) = run.summary_json.as_deref() else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
                continue;
            };
            let Some(steps) = value.get("steps").and_then(serde_json::Value::as_array) else {
                continue;
            };
            index.has_summary = true;
            let ambiguous = value.get("ambiguous_steps");
            for step in steps {
                if is_ambiguous(ambiguous, step.get("name")) {
                    continue;
                }
                // A refusal of invalid input does not confirm the operation.
                if step.get("negative").is_some_and(|value| !value.is_null()) {
                    continue;
                }
                let method = step.get("method").and_then(serde_json::Value::as_str);
                let path = step
                    .get("path_template")
                    .and_then(serde_json::Value::as_str);
                if let (Some(method), Some(path)) = (method, path) {
                    index
                        .steps
                        .entry((method.to_ascii_uppercase(), path_skeleton(path)))
                        .or_default()
                        .push(ProbeStep {
                            status: step
                                .get("status")
                                .and_then(serde_json::Value::as_u64)
                                .and_then(|status| u16::try_from(status).ok()),
                            status_matched: step
                                .get("status_matched")
                                .and_then(serde_json::Value::as_bool)
                                .unwrap_or(false),
                            error: step
                                .get("error")
                                .filter(|error| !error.is_null())
                                .map(ToString::to_string),
                        });
                }
            }
        }
        index
    }

    pub(super) fn coverage(&self, method: Method, path: &str) -> ProbeCoverage {
        if self.runs == 0 {
            return ProbeCoverage::NotRun;
        }
        let key = (method.as_str().to_ascii_uppercase(), path_skeleton(path));
        let Some(steps) = self.steps.get(&key) else {
            return ProbeCoverage::NotCovered;
        };
        if steps.iter().any(ProbeStep::confirmed) {
            ProbeCoverage::Confirmed
        } else {
            ProbeCoverage::Failed
        }
    }
}

/// Whether a recorded step fitted several stored routes, given the run's
/// `ambiguous_steps`. It does not say which of them answered.
pub(crate) fn is_ambiguous(
    ambiguous: Option<&serde_json::Value>,
    step: Option<&serde_json::Value>,
) -> bool {
    ambiguous
        .and_then(serde_json::Value::as_array)
        .zip(step)
        .is_some_and(|(names, step)| names.contains(step))
}

/// Name-independent path skeleton for probe/route matching.
///
/// Probe plans address saved variables as `{{name}}` while route fragments
/// spell templates as `{name}`, `:name`, `{name:regex}` or `:name(regex)`.
/// Collapse the double-brace form, normalize the template with the same rules
/// the adapters use, then replace every template expression with `{}` so only
/// the path shape is compared.
pub(super) fn path_skeleton(path: &str) -> String {
    let mut collapsed = String::with_capacity(path.len());
    let mut rest = path;
    while let Some(start) = rest.find("{{") {
        let Some(end) = rest[start + 2..].find("}}") else {
            break;
        };
        collapsed.push_str(&rest[..start]);
        collapsed.push('{');
        collapsed.push_str(&rest[start + 2..start + 2 + end]);
        collapsed.push('}');
        rest = &rest[start + 2 + end + 2..];
    }
    collapsed.push_str(rest);

    let normalized = normalize_path_template(&collapsed).path;
    let mut skeleton = String::with_capacity(normalized.len());
    let mut chars = normalized.chars();
    while let Some(ch) = chars.next() {
        if ch == '{' {
            for inner in chars.by_ref() {
                if inner == '}' {
                    break;
                }
            }
            skeleton.push_str("{}");
        } else {
            skeleton.push(ch);
        }
    }
    skeleton
}

#[derive(Default)]
pub(super) struct RowSet {
    rows: BTreeMap<(String, String), (CompletenessRow, Option<String>)>,
}

impl RowSet {
    pub(super) fn push(
        &mut self,
        subject: &str,
        capability: &str,
        status: CompletenessStatus,
        reason: Option<String>,
        pointer: Option<String>,
        grade: Option<&str>,
    ) {
        let row = CompletenessRow {
            subject: subject.to_owned(),
            capability: capability.to_owned(),
            status,
            reason,
            pointer,
            stored_pointer: None,
        };
        self.rows.insert(
            (row.subject.clone(), row.capability.clone()),
            (row, grade.map(str::to_owned)),
        );
    }

    /// Move the rows of `subject` from the route base `stored` to `emitted`.
    pub(super) fn rebase(&mut self, subject: &str, stored: &str, emitted: &str) {
        if stored == emitted {
            return;
        }
        let first = (subject.to_owned(), String::new());
        for (_, (row, _)) in self
            .rows
            .range_mut(first..)
            .take_while(|((owner, _), _)| owner == subject)
        {
            if let Some(pointer) = &row.pointer
                && let Some(moved) = rebase(stored, emitted, pointer)
            {
                row.stored_pointer = row.pointer.replace(moved);
            }
            // A reason can list the pointers of dropped fields.
            if let Some(reason) = &mut row.reason {
                *reason = reason.replace(&format!("{stored}/"), &format!("{emitted}/"));
            }
        }
    }

    pub(super) fn finish(self) -> CompletenessReport {
        let mut by_status = BTreeMap::from([
            ("absent".to_owned(), 0usize),
            ("known".to_owned(), 0),
            ("not_applicable".to_owned(), 0),
            ("unknown".to_owned(), 0),
        ]);
        let mut by_capability: BTreeMap<String, CompletenessTally> = BTreeMap::new();
        let mut totals = CompletenessTally::default();
        let mut rows = Vec::with_capacity(self.rows.len());
        for (row, grade) in self.rows.into_values() {
            *by_status.entry(row.status.as_str().to_owned()).or_default() += 1;
            by_capability
                .entry(row.capability.clone())
                .or_default()
                .record(row.status, grade.as_deref(), row.reason.as_deref());
            totals.record(row.status, grade.as_deref(), row.reason.as_deref());
            rows.push(row);
        }
        for tally in by_capability.values_mut() {
            tally.finish();
        }
        totals.finish();
        CompletenessReport {
            rows,
            by_status,
            by_capability,
            totals,
        }
    }
}

pub(super) fn status_has_no_content(status: &str) -> bool {
    let Ok(code) = status.parse::<u16>() else {
        // `default`, ranges (`2XX`) and extensions stay applicable.
        return false;
    };
    (100..200).contains(&code) || code == 204 || code == 304
}

/// Structural schema pointers (declaration, properties, items, constraints) without
/// description annotations.
pub(super) fn structural_schema_pointers(schema: &SchemaFragment) -> Vec<String> {
    let elements = flatten_schema_fragment(schema);
    let all: BTreeSet<String> = elements
        .iter()
        .map(|element| element.pointer.clone())
        .collect();
    let descriptions: BTreeSet<String> = all
        .iter()
        .filter(|pointer| {
            pointer
                .rsplit_once('/')
                .is_some_and(|(parent, token)| token == "description" && all.contains(parent))
        })
        .cloned()
        .collect();
    elements
        .into_iter()
        .map(|element| element.pointer)
        .filter(|pointer| !descriptions.contains(pointer))
        .collect()
}

pub(super) fn observed_count(kept: &BTreeMap<String, String>) -> Option<u32> {
    kept.values()
        .filter_map(|grade| grade.strip_prefix("observed:"))
        .filter_map(|count| count.parse::<u32>().ok())
        .max()
}

pub(super) fn normalize_grade(grade: &str) -> &str {
    if grade.starts_with("observed:") {
        return "observed";
    }
    match grade {
        "static" | "cited" | "inferred" => grade,
        _ => "unspecified",
    }
}

/// Evidence-strength order matching [`crate::core::evidence::merge_evidence`]:
/// `inferred` is the identity (weakest), then `cited`, `static`, `observed`;
/// an unspecified grade ranks last so a real grade always wins.
pub(super) fn grade_rank(grade: &str) -> u8 {
    match normalize_grade(grade) {
        "inferred" => 0,
        "cited" => 1,
        "static" => 2,
        "observed" => 3,
        _ => 4,
    }
}

/// Weakest (most conservative) grade in `grades`, preserving its spelling.
pub(super) fn weakest_grade<'a>(grades: &[&'a str]) -> Option<&'a str> {
    grades.iter().copied().min_by_key(|grade| grade_rank(grade))
}

/// Join at most five items for a stable, bounded reason string.
pub(super) fn bounded(items: &[String]) -> String {
    const MAX: usize = 5;
    if items.is_empty() {
        return "(none)".to_owned();
    }
    let mut out = items
        .iter()
        .take(MAX)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if items.len() > MAX {
        out.push_str(&format!(" (+{} more)", items.len() - MAX));
    }
    out
}
