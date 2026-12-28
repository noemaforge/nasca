use super::types::{ChangeProfile, ChangeSummary, ReportMode, RevisionInfo, Severity, Sides};
use crate::core::port_gate::{PortFailureClass, PortGrade};
use crate::fingerprint::LikelyRename;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Citation provenance of one evidence element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceCitation {
    /// Repository-relative source file.
    pub file: String,
    /// First cited line (1-based).
    pub start_line: u32,
    /// Last cited line (1-based, inclusive).
    pub end_line: u32,
}

impl fmt::Display for EvidenceCitation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.start_line == self.end_line {
            write!(f, "{}:{}", self.file, self.start_line)
        } else {
            write!(f, "{}:{}-{}", self.file, self.start_line, self.end_line)
        }
    }
}

/// One `evidence.json` element joined to a change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceRef {
    /// Pointer that actually matched (may be a parent of the change pointer).
    pub pointer: String,
    /// Evidence grade (`static`, `cited`, `observed:N`, `inferred`).
    pub evidence: String,
    /// Verified citation, when the element carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<EvidenceCitation>,
}

/// One classified contract change, with evidence from both sides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// Stable machine-readable change kind.
    pub kind: String,
    /// Breaking / review / non-breaking.
    pub severity: Severity,
    /// Canonical RFC 6901 pointer of the changed element.
    pub pointer: String,
    /// HTTP method, for operation-scoped changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// Route path, for operation-scoped changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// What the older contract had.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// What the newer contract has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// Evidence at the older revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_before: Option<EvidenceRef>,
    /// Evidence at the newer revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_after: Option<EvidenceRef>,
    /// Operations that reach the changed schema (or the operation itself).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected_operations: Vec<String>,
    /// Port-profile per-delta grade (`PORT-DRIFT`, `PORT-ADDED`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grade: Option<PortGrade>,
    /// Likely schema rename hint for a remove+add pair in the port profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub likely_rename: Option<LikelyRename>,
    /// Extra diagnostic detail (for example skew changed fields).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Pointer to look up on the older side (differs for moves/renames).
    #[serde(skip)]
    pub(crate) pointer_before: Option<String>,
    /// Pointer to look up on the newer side.
    #[serde(skip)]
    pub(crate) pointer_after: Option<String>,
    /// Do not look up evidence on the older side (element was added).
    #[serde(skip)]
    pub(crate) skip_before: bool,
    /// Do not look up evidence on the newer side (element was removed).
    #[serde(skip)]
    pub(crate) skip_after: bool,
}

impl Change {
    /// Construct a change with no before/after or evidence yet.
    #[must_use]
    pub fn new(kind: impl Into<String>, severity: Severity, pointer: impl Into<String>) -> Self {
        let kind = kind.into();
        // An added element has no previous evidence and a removed element has
        // no current evidence; looking up the same pointer on the other side
        // would misattribute a sibling that now occupies that index. Members
        // of a container that exists on both sides (enum values, media types)
        // are the exception: the container pointer is valid on both sides.
        let container_member = matches!(
            kind.as_str(),
            "schema_enum_value_added"
                | "schema_enum_value_removed"
                | "media_type_added"
                | "media_type_removed"
        );
        let skip_before = kind.ends_with("_added") && !container_member;
        let skip_after = kind.ends_with("_removed") && !container_member;
        Self {
            kind,
            severity,
            pointer: pointer.into(),
            method: None,
            path: None,
            before: None,
            after: None,
            evidence_before: None,
            evidence_after: None,
            affected_operations: Vec::new(),
            grade: None,
            likely_rename: None,
            detail: None,
            pointer_before: None,
            pointer_after: None,
            skip_before,
            skip_after,
        }
    }

    /// Scope the change to one operation.
    #[must_use]
    pub fn with_operation(mut self, method: &str, path: &str) -> Self {
        self.method = Some(method.to_ascii_uppercase());
        self.path = Some(path.to_owned());
        self
    }

    /// Record the older value.
    #[must_use]
    pub fn with_before(mut self, before: impl Into<String>) -> Self {
        self.before = Some(before.into());
        self
    }

    /// Record the newer value.
    #[must_use]
    pub fn with_after(mut self, after: impl Into<String>) -> Self {
        self.after = Some(after.into());
        self
    }

    /// Record the older value when present.
    #[must_use]
    pub fn with_before_opt(mut self, before: Option<String>) -> Self {
        self.before = before;
        self
    }

    /// Record the newer value when present.
    #[must_use]
    pub fn with_after_opt(mut self, after: Option<String>) -> Self {
        self.after = after;
        self
    }

    /// Look up older evidence at a different pointer (moves/renames).
    #[must_use]
    pub fn with_pointer_before(mut self, pointer: impl Into<String>) -> Self {
        self.pointer_before = Some(pointer.into());
        self
    }

    /// Look up newer evidence at a different pointer (moves/renames).
    #[must_use]
    pub fn with_pointer_after(mut self, pointer: impl Into<String>) -> Self {
        self.pointer_after = Some(pointer.into());
        self
    }

    /// Pre-fill affected operations (otherwise derived from the pointer).
    #[must_use]
    pub fn with_affected_operations(mut self, operations: Vec<String>) -> Self {
        self.affected_operations = operations;
        self
    }

    /// Attach a port-profile grade.
    #[must_use]
    pub fn with_grade(mut self, grade: PortGrade) -> Self {
        self.grade = Some(grade);
        self
    }

    /// Attach a likely schema rename hint.
    #[must_use]
    pub fn with_likely_rename(mut self, likely_rename: LikelyRename) -> Self {
        self.likely_rename = Some(likely_rename);
        self
    }

    /// Attach extra diagnostic detail.
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// `METHOD /path` label when the change is operation-scoped.
    #[must_use]
    pub(super) fn operation_label(&self) -> Option<String> {
        self.method
            .as_deref()
            .zip(self.path.as_deref())
            .map(|(method, path)| format!("{method} {path}"))
    }
}

/// Port-profile gate summary and exit-code class.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortGateSummary {
    /// Whether the gate passed (exit code `0`).
    pub passed: bool,
    /// Process exit code implied by this report (`0` or a port failure code).
    pub exit_code: i32,
    /// Added fingerprint deltas observed.
    pub added: usize,
    /// Missing fingerprint deltas observed.
    pub missing: usize,
    /// Changed fingerprint deltas observed.
    pub changed: usize,
    /// Whether `--allow-added` was set.
    pub allowed_added: bool,
    /// Whether `--allow-missing` was set.
    pub allowed_missing: bool,
    /// Whether a sidecar was missing on either side, or the port's sidecar
    /// did not support its contract.
    pub evidence_missing: bool,
    /// Port contract elements in scope without supporting evidence.
    #[serde(default)]
    pub evidence_uncovered: usize,
    /// Port citations that failed against `--port-source`. Omitted when no
    /// source was given and citations were not checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_stale: Option<usize>,
    /// Structural problems of the port's sidecar that are not about a
    /// required element.
    #[serde(default)]
    pub evidence_malformed: usize,
    /// Whether `--skip-evidence` was set.
    pub skip_evidence: bool,
    /// Whether fingerprint versions differed between sides.
    pub fingerprint_skew: bool,
    /// Accepted version pair (`FROM:TO`), when `--accept-fingerprint-skew`
    /// matched the observed pair.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_skew: Option<String>,
    /// Version of the older/from fingerprint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_fingerprint: Option<u32>,
    /// Version of the newer/to fingerprint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_fingerprint: Option<u32>,
    /// Winning failure class when the gate failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_class: Option<PortFailureClass>,
    /// Brief bundle directory supplying the operation scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub briefs: Option<String>,
    /// Number of manifest operations compared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_operations: Option<usize>,
    /// Operations excluded from fingerprint comparison by the manifest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub out_of_scope_operations: Vec<String>,
}

/// The full contract change report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeReport {
    /// Older revision.
    pub from: RevisionInfo,
    /// Newer revision.
    pub to: RevisionInfo,
    /// Spec path compared, when a committed spec was used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec_path: Option<String>,
    /// Comparison mode; omitted when `git` for backward compatibility.
    #[serde(default, skip_serializing_if = "ReportMode::is_git")]
    pub mode: ReportMode,
    /// Diff profile; omitted when `standard` for backward compatibility.
    #[serde(default, skip_serializing_if = "ChangeProfile::is_standard")]
    pub profile: ChangeProfile,
    /// Structural diff engine actually used (`nasca` or `vimanam`).
    pub engine: String,
    /// Version reported by the selected Vimanam binary, when it was used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vimanam_version: Option<String>,
    /// Aggregated counts.
    pub summary: ChangeSummary,
    /// How each side was obtained.
    pub sides: Sides,
    /// Sorted, de-duplicated changes. In the `port` profile these are
    /// fingerprint-level delta records carrying `grade`.
    pub changes: Vec<Change>,
    /// Port-profile gate summary; present only in the `port` profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port_gate: Option<PortGateSummary>,
    /// Non-fatal notes (degraded Vimanam, missing evidence, dirty tree, ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl ChangeReport {
    /// Sort and de-duplicate changes deterministically, then recompute the
    /// severity summary.
    pub fn finalize(&mut self) {
        self.changes.sort_by(|left, right| {
            left.severity
                .cmp(&right.severity)
                .then_with(|| left.pointer.cmp(&right.pointer))
                .then_with(|| left.kind.cmp(&right.kind))
                .then_with(|| left.method.cmp(&right.method))
                .then_with(|| left.path.cmp(&right.path))
                .then_with(|| left.before.cmp(&right.before))
                .then_with(|| left.after.cmp(&right.after))
                .then_with(|| left.grade.cmp(&right.grade))
                .then_with(|| left.likely_rename.cmp(&right.likely_rename))
                .then_with(|| left.detail.cmp(&right.detail))
        });
        self.changes.dedup_by(|left, right| {
            left.kind == right.kind
                && left.severity == right.severity
                && left.pointer == right.pointer
                && left.before == right.before
                && left.after == right.after
                && left.grade == right.grade
        });
        self.summary.breaking = count_severity(&self.changes, Severity::Breaking);
        self.summary.non_breaking = count_severity(&self.changes, Severity::NonBreaking);
        self.summary.review = count_severity(&self.changes, Severity::Review);
    }

    /// Process exit code implied by this report.
    ///
    /// Standard reports always return `0` (the report is the product, not a
    /// gate). Port reports return the winning gate failure code (`3` drift,
    /// `4` missing evidence, `5` fingerprint skew) or `0` when the gate passes.
    #[must_use]
    pub fn exit_code(&self) -> i32 {
        self.port_gate.as_ref().map_or(0, |gate| gate.exit_code)
    }

    /// Render the report as a Markdown PR comment.
    #[must_use]
    pub fn render_markdown(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        out.push_str("# Contract change report\n\n");
        let profile_suffix = if self.profile == ChangeProfile::Port {
            " · profile `port`"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "{} → {} · engine `{}`{}{}",
            self.from.label(),
            self.to.label(),
            self.engine,
            self.vimanam_version
                .as_deref()
                .map(|version| format!(" (vimanam {version})"))
                .unwrap_or_default(),
            profile_suffix
        );
        if let Some(spec) = &self.spec_path {
            let _ = writeln!(out, "\nspec: `{spec}`");
        }
        if self.mode == ReportMode::Plain {
            let _ = writeln!(out, "\nmode: `plain`");
            for (label, side) in [("from", &self.sides.from), ("to", &self.sides.to)] {
                let _ = writeln!(
                    out,
                    "- {label}: spec `{}` (sha256 `{}`) · evidence `{}` (sha256 `{}`)",
                    side.spec_path.as_deref().unwrap_or("(none)"),
                    side.spec_sha256.as_deref().unwrap_or("(none)"),
                    side.evidence_path.as_deref().unwrap_or("(none)"),
                    side.evidence_sha256.as_deref().unwrap_or("(none)")
                );
            }
        }
        let _ = writeln!(
            out,
            "\n**Summary:** {} breaking · {} non-breaking · {} review · \
             operations +{} / -{} / ~{}",
            self.summary.breaking,
            self.summary.non_breaking,
            self.summary.review,
            self.summary.operations_added,
            self.summary.operations_removed,
            self.summary.operations_changed
        );
        if let Some(gate) = &self.port_gate {
            let _ = writeln!(
                out,
                "\n**Port gate:** {} (exit {}) · added {} · missing {} · changed {}",
                if gate.passed { "pass" } else { "fail" },
                gate.exit_code,
                gate.added,
                gate.missing,
                gate.changed
            );
            let citations = gate.evidence_stale.map_or_else(
                || "citations not checked against source".to_owned(),
                |stale| format!("{stale} stale citation(s)"),
            );
            let malformed = match gate.evidence_malformed {
                0 => String::new(),
                count => format!(" · {count} structural problem(s)"),
            };
            let _ = writeln!(
                out,
                "\n**Port evidence:** {} unsupported element(s) · {citations}{malformed}",
                gate.evidence_uncovered
            );
        }
        for warning in &self.warnings {
            let _ = writeln!(out, "\n> warning: {warning}");
        }
        if self.changes.is_empty() {
            if self.profile == ChangeProfile::Port {
                let _ = writeln!(
                    out,
                    "\nNo structural fingerprint changes between `{}` and `{}`.",
                    self.from.reference, self.to.reference
                );
            } else {
                let _ = writeln!(
                    out,
                    "\nNo contract changes between `{}` and `{}`.",
                    short_commit(&self.from.commit),
                    short_commit(&self.to.commit)
                );
            }
            return out;
        }
        for severity in [Severity::Breaking, Severity::Review, Severity::NonBreaking] {
            let group: Vec<&Change> = self
                .changes
                .iter()
                .filter(|change| change.severity == severity)
                .collect();
            if group.is_empty() {
                continue;
            }
            let _ = writeln!(out, "\n## {} ({})\n", severity.heading(), group.len());
            for change in group {
                render_change_markdown(&mut out, change);
            }
        }
        out
    }
}

fn count_severity(changes: &[Change], severity: Severity) -> usize {
    changes
        .iter()
        .filter(|change| change.severity == severity)
        .count()
}

fn render_change_markdown(out: &mut String, change: &Change) {
    use std::fmt::Write as _;
    let label = change.grade.map_or_else(
        || change.severity.label().to_owned(),
        |grade| grade.as_str().to_owned(),
    );
    let _ = writeln!(
        out,
        "- **{}** {} at `{}`",
        label, change.kind, change.pointer
    );
    if let Some(label) = change.operation_label() {
        let _ = writeln!(out, "  - subject: `{label}`");
    }
    if let Some(before) = &change.before {
        let _ = writeln!(out, "  - before: `{}`", one_line(before));
    }
    if let Some(after) = &change.after {
        let _ = writeln!(out, "  - after: `{}`", one_line(after));
    }
    if let Some(hint) = &change.likely_rename {
        let _ = writeln!(out, "  - likely rename: `{}` -> `{}`", hint.from, hint.to);
    }
    if let Some(detail) = &change.detail {
        let _ = writeln!(out, "  - detail: {}", one_line(detail));
    }
    match &change.evidence_before {
        Some(evidence) => {
            let _ = writeln!(out, "  - previous evidence: {}", render_evidence(evidence));
        }
        None => {
            let _ = writeln!(out, "  - previous evidence: none stored");
        }
    }
    match &change.evidence_after {
        Some(evidence) => {
            let _ = writeln!(out, "  - current evidence: {}", render_evidence(evidence));
        }
        None => {
            let _ = writeln!(out, "  - current evidence: none stored");
        }
    }
    if !change.affected_operations.is_empty() {
        let _ = writeln!(
            out,
            "  - affected operations: {}",
            change
                .affected_operations
                .iter()
                .map(|operation| format!("`{operation}`"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
}

fn render_evidence(evidence: &EvidenceRef) -> String {
    match &evidence.citation {
        Some(citation) => format!(
            "`{}` at `{citation}` (`{}`)",
            evidence.evidence, evidence.pointer
        ),
        None => format!("`{}` (`{}`)", evidence.evidence, evidence.pointer),
    }
}

fn one_line(text: &str) -> String {
    text.replace(['\n', '\r'], " ")
}

pub(super) fn short_commit(commit: &str) -> &str {
    commit.get(..commit.len().min(7)).unwrap_or(commit)
}
