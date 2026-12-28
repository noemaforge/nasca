use super::log::{kebab, port_artifact_path};
use super::rules::{drop_rule_id, exclusion_rule_id, port_rule_id, stale_rule_id};
use super::types::{SarifFinding, SarifLevel};
use crate::app::{ObservedReset, StaleCitation};
use crate::changes::{Change, ChangeReport, PortGrade};
use crate::completeness::CompletenessRow;
use crate::core::fragment::Citation;
use crate::io::vimanam::HygieneFinding;
use crate::policy::PolicyViolation;
use crate::semantic_checks::SemanticFinding;
use crate::standalone::{StandaloneObservedReset, StandaloneReport, StandaloneStale};
use crate::type_mismatch::TypeMismatch;
use serde_json::json;
use std::path::Path;

impl SarifFinding {
    // -- Finding-source constructors -------------------------------------

    /// A citation-gate drop stored in the `drops` table.
    #[must_use]
    pub fn from_drop(
        task_id: &str,
        element_kind: &str,
        pointer: &str,
        reason: &str,
        citation: Option<&Citation>,
    ) -> Self {
        let message = if citation.is_some() {
            format!("citation gate dropped {element_kind} {pointer} ({reason})")
        } else {
            format!(
                "citation gate dropped {element_kind} {pointer} ({reason}); no citation recorded"
            )
        };
        let mut finding = Self::new(drop_rule_id(reason), SarifLevel::Error, message)
            .with_task(task_id, task_id)
            .with_pointer(pointer)
            .with_citation(citation);
        finding.evidence = Some(element_kind.to_owned());
        finding.verdict = Some(reason.to_owned());
        finding
    }

    /// A stored schema type/requiredness mismatch (issue #89).
    #[must_use]
    pub fn from_type_mismatch(mismatch: &TypeMismatch, citation: Option<&Citation>) -> Self {
        let kind = mismatch.kind();
        let mut finding = Self::new(
            "nasca/type-mismatch",
            SarifLevel::Warning,
            format!("{} at {}", mismatch.detail(), mismatch.pointer),
        )
        .with_task(
            format!("schema:{}", mismatch.schema),
            mismatch.schema.clone(),
        )
        .with_pointer(mismatch.pointer.clone())
        .with_citation(citation)
        .with_property("mismatchKind", json!(kind))
        .with_property("expected", json!(mismatch.expected()))
        .with_property("observed", json!(mismatch.observed()));
        finding.verdict = Some(kind.to_owned());
        finding
    }

    /// A stored semantic-consistency finding (issue #101).
    #[must_use]
    pub fn from_semantic(finding: &SemanticFinding, citation: Option<&Citation>) -> Self {
        let kind = finding.kind.as_str();
        let mut sarif = Self::new(
            format!("nasca/semantic/{kind}"),
            SarifLevel::Warning,
            format!("{kind} at {}: {}", finding.pointer, finding.detail),
        )
        .with_task(finding.task_id.clone(), finding.target_key.clone())
        .with_pointer(finding.pointer.clone())
        .with_citation(citation)
        .with_property("confidence", json!(finding.confidence.as_str()));
        if let Some(expected) = &finding.expected {
            sarif = sarif.with_property("expected", json!(expected));
        }
        if let Some(observed) = &finding.observed {
            sarif = sarif.with_property("observed", json!(observed));
        }
        sarif.evidence = Some(finding.element_kind.clone());
        sarif.verdict = Some(finding.confidence.as_str().to_owned());
        sarif
    }

    /// A path-template/path-parameter finding (issue #99).
    #[must_use]
    pub fn from_path_finding(finding: &HygieneFinding, citation: Option<&Citation>) -> Self {
        Self::from_hygiene_like("nasca/path", SarifLevel::Error, finding, citation)
    }

    /// A hygiene finding from `nasca check` (Vimanam Contract v2).
    #[must_use]
    pub fn from_hygiene_finding(finding: &HygieneFinding, citation: Option<&Citation>) -> Self {
        Self::from_hygiene_like("nasca/hygiene", SarifLevel::Warning, finding, citation)
    }

    fn from_hygiene_like(
        family: &str,
        level: SarifLevel,
        finding: &HygieneFinding,
        citation: Option<&Citation>,
    ) -> Self {
        let mut sarif = Self::new(
            format!("{family}/{}", finding.kind),
            level,
            format!(
                "{} at {} ({}): {}",
                finding.kind, finding.pointer, finding.target_key, finding.detail
            ),
        )
        .with_task(finding.task_id.clone(), finding.target_key.clone())
        .with_pointer(finding.pointer.clone())
        .with_citation(citation);
        if let Some(expected) = &finding.expected {
            sarif = sarif.with_property("expected", json!(expected));
        }
        if let Some(observed) = &finding.observed {
            sarif = sarif.with_property("observed", json!(observed));
        }
        sarif.evidence = Some(finding.element_kind.clone());
        sarif.verdict = Some(finding.kind.clone());
        sarif
    }

    /// A hygiene requeue payload recorded on a `requeue` task.
    #[must_use]
    pub fn from_requeue_hygiene(
        code: &str,
        task_id: &str,
        target_key: &str,
        pointer: Option<&str>,
        citation: Option<&Citation>,
    ) -> Self {
        let pointer_text = pointer.unwrap_or("(no pointer)");
        let mut sarif = Self::new(
            format!("nasca/hygiene/{code}"),
            SarifLevel::Warning,
            format!("hygiene {code} at {pointer_text} ({target_key})"),
        )
        .with_task(task_id, target_key)
        .with_citation(citation);
        if let Some(pointer) = pointer {
            sarif = sarif.with_pointer(pointer);
        }
        sarif.verdict = Some(code.to_owned());
        sarif
    }

    /// A route exclusion (including unresolved framework mounts) recorded by
    /// discovery or refresh. Exclusions carry no citation.
    #[must_use]
    pub fn from_exclusion(task_id: &str, target_key: &str, reason: &str) -> Self {
        let mut sarif = Self::new(
            exclusion_rule_id(reason),
            SarifLevel::Warning,
            format!("route excluded: {target_key} ({reason}); no source citation recorded"),
        )
        .with_task(task_id, target_key);
        sarif.verdict = Some(reason.to_owned());
        sarif
    }

    /// A policy violation (issue #106). Policy rules are workspace-level, so
    /// there is no source location; the message carries the rule and values.
    #[must_use]
    pub fn from_policy_violation(violation: &PolicyViolation) -> Self {
        let mut sarif = Self::new(
            format!("nasca/policy/{}", kebab(&violation.rule)),
            SarifLevel::Error,
            format!(
                "policy {}: {} (limit {}, actual {}, source {})",
                violation.rule,
                violation.message,
                violation.limit,
                violation.actual,
                violation.source
            ),
        )
        .with_property("rule", json!(violation.rule))
        .with_property("limit", violation.limit.clone())
        .with_property("actual", violation.actual.clone())
        .with_property("source", json!(violation.source));
        sarif.verdict = Some("violated".to_owned());
        sarif
    }

    /// One completeness row classified `unknown` or `absent` (issue #102).
    /// Other statuses return `None`: they are not findings.
    #[must_use]
    pub fn from_completeness_row(
        row: &CompletenessRow,
        citation: Option<&Citation>,
    ) -> Option<Self> {
        let (rule, level) = match row.status {
            crate::completeness::CompletenessStatus::Unknown => {
                ("nasca/completeness/unknown", SarifLevel::Warning)
            }
            crate::completeness::CompletenessStatus::Absent => {
                ("nasca/completeness/absent", SarifLevel::Note)
            }
            _ => return None,
        };
        let reason = row.reason.as_deref().unwrap_or("no reason recorded");
        let pointer_text = row.pointer.as_deref().unwrap_or("(no pointer)");
        let message = format!(
            "completeness {} for {}: {} ({reason}) at {pointer_text}",
            row.capability,
            row.subject,
            row.status.as_str()
        );
        let mut sarif =
            Self::new(rule, level, message).with_task(row.subject.clone(), row.subject.clone());
        if let Some(pointer) = &row.pointer {
            sarif = sarif.with_pointer(pointer.clone());
        }
        sarif = sarif
            .with_citation(citation)
            .with_property("capability", json!(row.capability))
            .with_property("status", json!(row.status.as_str()));
        if let Some(reason) = &row.reason {
            sarif = sarif.with_property("reason", json!(reason));
        }
        sarif.verdict = Some(row.status.as_str().to_owned());
        sarif.identity = Some(row.capability.clone());
        Some(sarif)
    }

    /// A stale citation from workspace `nasca verify`. `strict` raises the
    /// level to error (portable `--strict`); workspace verify is report-only.
    #[must_use]
    pub fn from_stale(stale: &StaleCitation, strict: bool) -> Self {
        let level = if strict {
            SarifLevel::Error
        } else {
            SarifLevel::Warning
        };
        let reason = stale.drop_reason.as_str();
        let mut message = format!(
            "stale citation {} {}: {reason}",
            stale.task_id, stale.pointer
        );
        if let Some(dependency) = &stale.dependency {
            message.push_str(&format!(
                " (dependency {} {:?} at {})",
                dependency.kind.as_str(),
                dependency.name.as_deref().unwrap_or(""),
                dependency.file
            ));
        }
        if let Some(old) = &stale.old_snippet {
            message.push_str(&format!("; cited: {old}"));
        }
        if let Some(new) = &stale.new_snippet {
            message.push_str(&format!("; now: {new}"));
        }
        let mut sarif = Self::new(stale_rule_id(reason), level, message)
            .with_task(stale.task_id.clone(), stale.target_key.clone())
            .with_pointer(stale.pointer.clone())
            .with_citation(stale.citation.as_ref())
            .with_property("strict", json!(strict));
        if let Some(reason) = &stale.dependency_reason {
            sarif = sarif.with_property("dependencyReason", json!(reason));
        }
        sarif.verdict = Some(reason.to_owned());
        sarif
    }

    /// An observed reset from workspace `nasca verify` (informational).
    #[must_use]
    pub fn from_observed_reset(reset: &ObservedReset) -> Self {
        let mut sarif = Self::new(
            "nasca/stale/observed-reset",
            SarifLevel::Note,
            format!(
                "observed evidence reset {} {}: {} -> {}",
                reset.task_id, reset.pointer, reset.previous_evidence, reset.new_evidence
            ),
        )
        .with_task(reset.task_id.clone(), reset.target_key.clone())
        .with_pointer(reset.pointer.clone())
        .with_citation(
            reset
                .new_citation
                .as_ref()
                .or(reset.previous_citation.as_ref()),
        );
        sarif.evidence = Some(reset.new_evidence.clone());
        sarif.verdict = Some("observedReset".to_owned());
        sarif
    }

    /// A stale claim from portable `nasca verify --spec`.
    #[must_use]
    pub fn from_standalone_stale(stale: &StandaloneStale, strict: bool) -> Self {
        let level = if strict {
            SarifLevel::Error
        } else {
            SarifLevel::Warning
        };
        let citation = stale.citation.as_ref().map(|citation| Citation {
            file: citation.file.clone(),
            start_line: citation.start_line,
            end_line: citation.end_line,
            snippet: String::new(),
        });
        let detail = stale.detail.as_deref().unwrap_or("no detail recorded");
        let mut sarif = Self::new(
            stale_rule_id(&stale.reason),
            level,
            format!(
                "stale claim {} ({}): {}; {detail}",
                stale.pointer, stale.element_kind, stale.reason
            ),
        )
        .with_pointer(stale.pointer.clone())
        .with_citation(citation.as_ref())
        .with_property("evidence", json!(stale.evidence))
        .with_property("strict", json!(strict));
        sarif.verdict = Some(stale.reason.clone());
        sarif
    }

    /// One runtime observation the portable gate cannot reproduce.
    #[must_use]
    pub fn from_standalone_observed_reset(reset: &StandaloneObservedReset) -> Self {
        let mut sarif = Self::new(
            "nasca/stale/observed-reset",
            SarifLevel::Note,
            format!(
                "non-reproducible observation {} ({}): {} -> {} ({})",
                reset.pointer,
                reset.element_kind,
                reset.previous_evidence,
                reset.new_evidence.as_deref().unwrap_or("no grade retained"),
                reset.reason
            ),
        )
        .with_pointer(reset.pointer.clone());
        sarif.verdict = Some(reset.reason.clone());
        sarif
    }

    /// A spec element with no evidence entry from portable verification.
    #[must_use]
    pub fn missing_evidence(pointer: &str) -> Self {
        Self::new(
            "nasca/standalone/missing-evidence",
            SarifLevel::Warning,
            format!("evidence coverage: spec element {pointer} has no evidence entry"),
        )
        .with_pointer(pointer)
    }

    /// An evidence entry that names no spec element from portable
    /// verification.
    #[must_use]
    pub fn orphan_evidence(pointer: &str) -> Self {
        Self::new(
            "nasca/standalone/orphan-evidence",
            SarifLevel::Warning,
            format!("evidence coverage: evidence entry {pointer} names no spec element"),
        )
        .with_pointer(pointer)
    }

    /// A structural evidence-sidecar error from portable verification.
    #[must_use]
    pub fn evidence_error(detail: &str) -> Self {
        let mut finding = Self::new(
            "nasca/standalone/evidence-error",
            SarifLevel::Error,
            format!("evidence sidecar: {detail}"),
        );
        finding.identity = Some(detail.to_owned());
        finding
    }

    /// The sidecar's recorded provenance commit differs from the checkout
    /// `HEAD` (portable verification reports it; `--strict` makes it exit 1).
    #[must_use]
    pub fn provenance_mismatch(recorded: Option<&str>, head: Option<&str>, strict: bool) -> Self {
        let level = if strict {
            SarifLevel::Error
        } else {
            SarifLevel::Warning
        };
        let recorded = recorded.unwrap_or("(not recorded)");
        let head = head.unwrap_or("(not a git checkout)");
        Self::new(
            "nasca/standalone/provenance-mismatch",
            level,
            format!("evidence provenance commit {recorded} does not match HEAD {head}"),
        )
        .with_property("recordedCommit", json!(recorded))
        .with_property("head", json!(head))
        .with_property("strict", json!(strict))
    }
}

impl SarifFinding {
    /// One port-gate record. The newer spec is the SARIF artifact; the
    /// original side's evidence citation remains in the message and stable
    /// fingerprint, but is not used as the result's physical location.
    #[must_use]
    pub fn from_port_change(
        change: &Change,
        port_spec: Option<&str>,
        level: SarifLevel,
        allowed: bool,
    ) -> Option<Self> {
        let grade = change.grade?;
        let mut message = format!("{} {} at {}", grade.as_str(), change.kind, change.pointer);
        if let Some(before) = &change.before {
            message.push_str(&format!("; before: {before}"));
        }
        if let Some(after) = &change.after {
            message.push_str(&format!("; after: {after}"));
        }
        if let Some(detail) = &change.detail {
            message.push_str(&format!("; {detail}"));
        }
        let citation = change.evidence_before.as_ref().and_then(|evidence| {
            evidence.citation.as_ref().map(|citation| Citation {
                file: citation.file.clone(),
                start_line: citation.start_line,
                end_line: citation.end_line,
                snippet: String::new(),
            })
        });
        if let Some(citation) = change
            .evidence_before
            .as_ref()
            .and_then(|evidence| evidence.citation.as_ref())
        {
            message.push_str(&format!("; original citation: {citation}"));
        } else {
            message.push_str("; original citation: none recorded");
        }
        if let Some(path) = port_spec {
            message.push_str(&format!("; port spec: {path}"));
        }

        // Delta values distinguish records that share a kind and pointer. For
        // missing evidence, use only the side label so an absolute temporary
        // sidecar path cannot destabilize the fingerprint.
        let identity = if grade == PortGrade::EvidenceMissing {
            format!(
                "{}|{}",
                change.kind,
                change
                    .before
                    .as_deref()
                    .and_then(|value| value.split(':').next())
                    .unwrap_or("unknown")
            )
        } else {
            format!(
                "{}|{}|{}",
                change.kind,
                change.before.as_deref().unwrap_or(""),
                change.after.as_deref().unwrap_or("")
            )
        };
        let mut finding = Self::new(port_rule_id(grade), level, message)
            .with_pointer(change.pointer.clone())
            .with_citation(citation.as_ref())
            .with_property("profile", json!("port"))
            .with_property("grade", json!(grade.as_str()))
            .with_property("changeKind", json!(change.kind))
            .with_property("allowed", json!(allowed));
        finding.identity = Some(identity);
        finding.verdict = Some(grade.as_str().to_owned());
        if let Some(evidence) = &change.evidence_before {
            finding.evidence = Some(evidence.evidence.clone());
        }
        if let (Some(method), Some(path)) = (&change.method, &change.path) {
            finding.target_key = Some(format!("{method} {path}"));
            finding = finding
                .with_property("method", json!(method))
                .with_property("path", json!(path));
        }
        if let Some(path) = port_spec {
            finding = finding
                .with_artifact(path)
                .with_property("portSpec", json!(path));
        }
        Some(finding)
    }

    /// Every record of a port-gate report, in the same unpaged set as the CLI
    /// JSON and Markdown reports. Relaxed records become warnings and
    /// `OUT-OF-SCOPE` records are notes; unrelaxed gate failures are errors.
    #[must_use]
    pub fn all_from_port(report: &ChangeReport) -> Vec<Self> {
        Self::all_from_port_at(report, Path::new("."))
    }

    /// Port findings with spec paths relativized to `artifact_root` when
    /// possible. Relative spec paths are resolved against the current
    /// directory first, then stripped against `artifact_root`. This lets the
    /// Action change working directory or `--repo` differ from cwd without
    /// losing the checkout-relative code-scanning location.
    #[must_use]
    pub fn all_from_port_at(report: &ChangeReport, artifact_root: &Path) -> Vec<Self> {
        let Some(gate) = &report.port_gate else {
            return Vec::new();
        };
        let port_spec = report
            .sides
            .to
            .spec_path
            .as_deref()
            .or(report.spec_path.as_deref())
            .map(|path| port_artifact_path(path, artifact_root));
        report
            .changes
            .iter()
            .filter_map(|change| {
                let grade = change.grade?;
                let (level, allowed) = match grade {
                    PortGrade::PortDrift => (SarifLevel::Error, false),
                    PortGrade::PortAdded => {
                        if gate.allowed_added {
                            (SarifLevel::Warning, true)
                        } else {
                            (SarifLevel::Error, false)
                        }
                    }
                    PortGrade::PortMissing => {
                        if gate.allowed_missing {
                            (SarifLevel::Warning, true)
                        } else {
                            (SarifLevel::Error, false)
                        }
                    }
                    PortGrade::EvidenceMissing => {
                        if gate.skip_evidence {
                            (SarifLevel::Warning, true)
                        } else {
                            (SarifLevel::Error, false)
                        }
                    }
                    PortGrade::FingerprintSkew => {
                        if gate.accepted_skew.is_some() {
                            (SarifLevel::Warning, true)
                        } else {
                            (SarifLevel::Error, false)
                        }
                    }
                    PortGrade::OutOfScope => (SarifLevel::Note, true),
                };
                Self::from_port_change(change, port_spec.as_deref(), level, allowed)
            })
            .collect()
    }

    /// Every finding of a portable verification report.
    #[must_use]
    pub fn all_from_standalone(report: &StandaloneReport) -> Vec<Self> {
        let mut findings = Vec::new();
        findings.extend(
            report
                .stale
                .iter()
                .map(|stale| Self::from_standalone_stale(stale, report.strict)),
        );
        findings.extend(
            report
                .missing_evidence
                .iter()
                .map(|pointer| Self::missing_evidence(pointer)),
        );
        findings.extend(
            report
                .orphan_evidence
                .iter()
                .map(|pointer| Self::orphan_evidence(pointer)),
        );
        findings.extend(
            report
                .observed_resets
                .iter()
                .map(Self::from_standalone_observed_reset),
        );
        findings.extend(
            report
                .evidence_errors
                .iter()
                .map(|detail| Self::evidence_error(detail)),
        );
        if report.provenance.matches_head == Some(false) {
            findings.push(Self::provenance_mismatch(
                report.provenance.recorded_commit.as_deref(),
                report.provenance.head.as_deref(),
                report.strict,
            ));
        }
        findings
    }
}
