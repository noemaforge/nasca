//! Monotone evidence reconciliation for differential CLI probes.
//!
//! Applies Nasca's Lean `Evidence.applyProbe` / `Probe.applyVerdict` laws:
//! - When every step for a command path passes, its evidence is confirmed once
//!   for the run (`inferred | cited | static -> observed:1`,
//!   `observed:N -> observed:N+1`).
//! - When any step for a command path fails or times out, a
//!   [`CliProbeMismatch`] requeue record is emitted for each failing step and
//!   the command's evidence grade is left unchanged (never upgraded and never
//!   silently downgraded).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::core::evidence::{Evidence, apply_probe};

use super::compare::{CliCompareReport, StepDiff};

/// Category of divergence recorded in a [`CliProbeMismatch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliMismatchKind {
    /// One or both binaries exceeded the step timeout.
    Timeout,
    /// Exit codes differed or missed `expect_exit`.
    ExitCode,
    /// Stdout differed under the step's comparison mode.
    Stdout,
    /// Stderr differed under the step's comparison mode.
    Stderr,
    /// One or more output files were added, removed, or modified.
    OutputFiles,
}

/// Requeue record emitted when a differential CLI probe step fails or times
/// out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliProbeMismatch {
    /// Probe step ID that failed.
    pub step_id: String,
    /// Command path associated with the failing step.
    pub command_path: Vec<String>,
    /// Failure categories observed on this step.
    pub kinds: Vec<CliMismatchKind>,
    /// Human-readable failure descriptions.
    pub reasons: Vec<String>,
    /// Evidence grade before reconciliation (`inferred`, `cited`, `static`, or
    /// `observed:<n>`).
    pub previous_evidence: String,
    /// Evidence grade after reconciliation (always equal to
    /// `previous_evidence` on mismatch).
    pub next_evidence: String,
    /// Always `true`: every mismatch requests agent requeue/investigation.
    pub requeue: bool,
}

/// Per-command evidence update summary produced by
/// [`reconcile_cli_evidence`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliEvidenceUpdate {
    /// Command path updated (or held unchanged on mismatch).
    pub command_path: Vec<String>,
    /// Whether all probe steps for this command passed.
    pub confirmed: bool,
    /// Total number of probe steps targeting this command in the report.
    pub steps_total: usize,
    /// Number of passing steps for this command.
    pub steps_passed: usize,
    /// Number of failing steps for this command.
    pub steps_failed: usize,
    /// Evidence grade prior to reconciliation.
    pub previous: Evidence,
    /// Evidence grade after reconciliation (`apply_probe(confirmed, previous)`).
    pub next: Evidence,
}

/// Combined outcome of reconciling a [`CliCompareReport`] against existing
/// per-command evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliEvidenceReconcileReport {
    /// Updated evidence map (preserves all untouched entries from `existing`).
    pub evidence: BTreeMap<Vec<String>, Evidence>,
    /// Per-command update summaries in deterministic command-path order.
    pub updates: Vec<CliEvidenceUpdate>,
    /// Mismatch requeue records (one per failing step in report order).
    pub mismatches: Vec<CliProbeMismatch>,
    /// Number of command paths confirmed and monotonically upgraded.
    pub confirmed_commands: usize,
    /// Number of command paths with at least one failing step.
    pub mismatched_commands: usize,
}

/// Format an [`Evidence`] grade using Nasca's canonical string spelling
/// (`inferred`, `cited`, `static`, `observed:<n>`).
#[must_use]
pub fn evidence_label(evidence: Evidence) -> String {
    evidence.as_str()
}

/// Parse a canonical evidence label (`inferred`, `cited`, `static`, or
/// `observed:<n>` with `n >= 1`).
#[must_use]
pub fn parse_evidence_label(label: &str) -> Option<Evidence> {
    match label {
        "inferred" => Some(Evidence::Inferred),
        "cited" => Some(Evidence::Cited),
        "static" => Some(Evidence::Static),
        _ => {
            let count = label.strip_prefix("observed:")?.parse::<u32>().ok()?;
            (count >= 1).then_some(Evidence::Observed(count))
        }
    }
}

/// Reconcile a [`CliCompareReport`] against existing per-command [`Evidence`]
/// grades using Nasca's monotone [`apply_probe`] rule.
///
/// - Commands untouched by `report` remain unchanged in the returned
///   `evidence` map.
/// - Commands where **all** steps in `report` passed are confirmed once:
///   `inferred | cited | static -> observed:1`, `observed:N -> observed:N+1`.
/// - Commands where **any** step failed or timed out are not upgraded (their
///   previous grade is preserved) and every failing step produces a
///   [`CliProbeMismatch`] record with `requeue: true`.
#[must_use]
pub fn reconcile_cli_evidence(
    existing: &BTreeMap<Vec<String>, Evidence>,
    report: &CliCompareReport,
) -> CliEvidenceReconcileReport {
    let mut grouped: BTreeMap<Vec<String>, Vec<&StepDiff>> = BTreeMap::new();
    for step in &report.steps {
        grouped
            .entry(step.command_path.clone())
            .or_default()
            .push(step);
    }

    let mut evidence = existing.clone();
    let mut updates = Vec::with_capacity(grouped.len());
    let mut mismatches = Vec::new();
    let mut confirmed_commands = 0usize;
    let mut mismatched_commands = 0usize;

    for (command_path, steps) in grouped {
        let previous = existing
            .get(&command_path)
            .copied()
            .unwrap_or(Evidence::Inferred);
        let steps_total = steps.len();
        let steps_passed = steps.iter().filter(|step| step.passed).count();
        let steps_failed = steps_total - steps_passed;
        let confirmed = steps_failed == 0 && steps_total > 0;
        let next = apply_probe(confirmed, previous);

        evidence.insert(command_path.clone(), next);
        if confirmed {
            confirmed_commands += 1;
        } else {
            mismatched_commands += 1;
            let prev_label = previous.as_str();
            let next_label = next.as_str();
            for step in steps.iter().filter(|step| !step.passed) {
                mismatches.push(CliProbeMismatch {
                    step_id: step.id.clone(),
                    command_path: command_path.clone(),
                    kinds: classify_mismatch_kinds(step),
                    reasons: step.failure_reasons.clone(),
                    previous_evidence: prev_label.clone(),
                    next_evidence: next_label.clone(),
                    requeue: true,
                });
            }
        }

        updates.push(CliEvidenceUpdate {
            command_path,
            confirmed,
            steps_total,
            steps_passed,
            steps_failed,
            previous,
            next,
        });
    }

    CliEvidenceReconcileReport {
        evidence,
        updates,
        mismatches,
        confirmed_commands,
        mismatched_commands,
    }
}

fn classify_mismatch_kinds(step: &StepDiff) -> Vec<CliMismatchKind> {
    let mut kinds = Vec::new();
    if step.orig_timed_out || step.port_timed_out {
        kinds.push(CliMismatchKind::Timeout);
    }
    if !step.exit_matched {
        kinds.push(CliMismatchKind::ExitCode);
    }
    if !step.stdout.matched {
        kinds.push(CliMismatchKind::Stdout);
    }
    if !step.stderr.matched {
        kinds.push(CliMismatchKind::Stderr);
    }
    if !step.file_diffs.is_empty() {
        kinds.push(CliMismatchKind::OutputFiles);
    }
    kinds
}
