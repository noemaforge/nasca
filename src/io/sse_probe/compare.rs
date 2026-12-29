//! Validation, differential comparison, and monotone evidence reconciliation
//! for captured SSE streams.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::core::evidence::{Evidence, apply_probe};

use super::client::CapturedSseStream;
use super::parser::SseFrame;
use super::plan::{SseIdOrdering, SsePayloadMode, SseProbePlan, SseProbeStep};

/// Category of SSE validation or differential comparison failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SseViolationKind {
    /// Response HTTP status did not match `step.expect_status`.
    UnexpectedStatus,
    /// An event listed in `step.expect_events` never appeared.
    MissingExpectedEvent,
    /// Event IDs decreased when `step.id_ordering = monotonic`.
    NonMonotonicId,
    /// A non-heartbeat frame arrived after a terminal event.
    TrailingFrameAfterTerminal,
    /// `step.require_heartbeat = true` but no heartbeat comment arrived.
    MissingHeartbeat,
    /// Phase-2 reconnect did not occur when `reconnect_after_frame` was set.
    MissingReconnectCapture,
    /// Phase-2 reconnect omitted or mismatched the expected `Last-Event-ID`.
    MissingLastEventIdHeader,
    /// `step.expect_reset_on_reconnect = true` but phase 2 emitted no `reset`.
    MissingResetOnReconnect,
    /// Original and ported streams emitted different frame counts.
    FrameCountMismatch,
    /// Original and ported frame event names differed.
    FrameEventMismatch,
    /// Original and ported frame IDs differed.
    FrameIdMismatch,
    /// Original and ported frame payloads differed under `payload_mode`.
    FramePayloadMismatch,
    /// Original and ported heartbeat comments differed.
    HeartbeatMismatch,
    /// Original and ported reconnect statuses differed.
    ReconnectStatusMismatch,
    /// Only one of the two streams performed a reconnect phase.
    ReconnectStreamMismatch,
}

/// One validation or differential comparison violation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SseViolation {
    /// Classification of the violation.
    pub kind: SseViolationKind,
    /// Stream phase (`"initial"` or `"reconnect"`).
    pub phase: String,
    /// Zero-based frame index inside `phase`, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_index: Option<usize>,
    /// Human-readable explanation.
    pub detail: String,
}

/// Validation result for one captured SSE stream against its step rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SseStepValidation {
    /// Step ID.
    pub step_id: String,
    /// Whether no violations were found.
    pub passed: bool,
    /// All violations found (empty when `passed` is `true`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub violations: Vec<SseViolation>,
}

/// Differential comparison result for one SSE probe step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SseStepDiff {
    /// Step ID.
    pub step_id: String,
    /// Whether both streams passed validation and matched differentially.
    pub passed: bool,
    /// Rule violations on the original stream.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub orig_violations: Vec<SseViolation>,
    /// Rule violations on the ported stream.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub port_violations: Vec<SseViolation>,
    /// Differential mismatches between original and ported streams.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diff_violations: Vec<SseViolation>,
}

/// Combined differential report across all steps of an [`SseProbePlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SseCompareReport {
    /// Total number of steps compared.
    pub total_steps: usize,
    /// Number of passing steps.
    pub passed_steps: usize,
    /// Number of failing steps.
    pub failed_steps: usize,
    /// Whether every step passed.
    pub all_passed: bool,
    /// Per-step diff results.
    pub steps: Vec<SseStepDiff>,
}

/// Monotone evidence reconciliation outcome for a single SSE probe step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseReconcileOutcome {
    /// Step ID.
    pub step_id: String,
    /// Whether the step passed all checks and diffs.
    pub confirmed: bool,
    /// Evidence grade before reconciliation.
    pub previous: Evidence,
    /// Evidence grade after reconciliation (`apply_probe(confirmed, previous)`).
    pub next: Evidence,
    /// Canonical string label for `previous`.
    pub previous_label: String,
    /// Canonical string label for `next`.
    pub next_label: String,
    /// `true` when any violation or mismatch occurred (never silently upgrades).
    pub requeue: bool,
    /// All violations that prevented confirmation.
    pub violations: Vec<SseViolation>,
}

/// Recursively sort all JSON object keys so comparison is independent of key
/// order while preserving array element order.
#[must_use]
pub fn canonicalize_json(value: Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.into_iter().map(canonicalize_json).collect()),
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> = map
                .into_iter()
                .map(|(k, v)| (k, canonicalize_json(v)))
                .collect();
            let mut out = Map::new();
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        other => other,
    }
}

/// Validate a captured SSE stream against the rules declared on `step`.
#[must_use]
pub fn validate_captured_stream(
    step: &SseProbeStep,
    stream: &CapturedSseStream,
) -> SseStepValidation {
    let mut violations = Vec::new();

    if stream.status != step.expect_status {
        violations.push(SseViolation {
            kind: SseViolationKind::UnexpectedStatus,
            phase: "initial".to_owned(),
            frame_index: None,
            detail: format!(
                "expected HTTP {}, got {}",
                step.expect_status, stream.status
            ),
        });
    }

    validate_phase_frames(step, "initial", &stream.frames, &mut violations);

    let mut saw_heartbeat = stream.frames.iter().any(|f| f.is_heartbeat);
    let mut seen_events: Vec<&str> = stream
        .frames
        .iter()
        .filter(|f| !f.is_heartbeat)
        .map(|f| f.event.as_str())
        .collect();

    if let Some(reconnect) = &stream.reconnect {
        if reconnect.status != step.expect_status {
            violations.push(SseViolation {
                kind: SseViolationKind::UnexpectedStatus,
                phase: "reconnect".to_owned(),
                frame_index: None,
                detail: format!(
                    "expected reconnect HTTP {}, got {}",
                    step.expect_status, reconnect.status
                ),
            });
        }
        if let Some(expected_id) = &stream.last_event_id
            && reconnect.sent_last_event_id.as_deref() != Some(expected_id.as_str())
        {
            violations.push(SseViolation {
                kind: SseViolationKind::MissingLastEventIdHeader,
                phase: "reconnect".to_owned(),
                frame_index: None,
                detail: format!(
                    "expected Last-Event-ID {expected_id:?}, sent {:?}",
                    reconnect.sent_last_event_id
                ),
            });
        }
        validate_phase_frames(step, "reconnect", &reconnect.frames, &mut violations);
        saw_heartbeat |= reconnect.frames.iter().any(|f| f.is_heartbeat);
        seen_events.extend(
            reconnect
                .frames
                .iter()
                .filter(|f| !f.is_heartbeat)
                .map(|f| f.event.as_str()),
        );

        let saw_reset = reconnect
            .frames
            .iter()
            .any(|f| !f.is_heartbeat && f.event == "reset");
        if step.expect_reset_on_reconnect && !saw_reset {
            violations.push(SseViolation {
                kind: SseViolationKind::MissingResetOnReconnect,
                phase: "reconnect".to_owned(),
                frame_index: None,
                detail: "expected a `reset` event on reconnect".to_owned(),
            });
        }

        // Cross-phase monotonicity when no reset event cleared the stream.
        if step.id_ordering == SseIdOrdering::Monotonic
            && !saw_reset
            && let Some(prev_id) = stream.last_event_id.as_deref()
            && let Some((idx, first_frame)) = reconnect
                .frames
                .iter()
                .enumerate()
                .find(|(_, f)| !f.is_heartbeat && f.id.is_some())
            && let Some(curr_id) = first_frame.id.as_deref()
            && compare_event_ids(curr_id, prev_id) == Ordering::Less
        {
            violations.push(SseViolation {
                kind: SseViolationKind::NonMonotonicId,
                phase: "reconnect".to_owned(),
                frame_index: Some(idx),
                detail: format!(
                    "reconnect event id {curr_id:?} decreased below initial last id {prev_id:?}"
                ),
            });
        }
    } else if step.reconnect_after_frame.is_some() {
        violations.push(SseViolation {
            kind: SseViolationKind::MissingReconnectCapture,
            phase: "reconnect".to_owned(),
            frame_index: None,
            detail: "step configured reconnect_after_frame but no reconnect capture occurred"
                .to_owned(),
        });
    }

    for expected in &step.expect_events {
        if !seen_events.contains(&expected.as_str()) {
            violations.push(SseViolation {
                kind: SseViolationKind::MissingExpectedEvent,
                phase: "initial".to_owned(),
                frame_index: None,
                detail: format!("expected event `{expected}` was not observed"),
            });
        }
    }

    if step.require_heartbeat && !saw_heartbeat {
        violations.push(SseViolation {
            kind: SseViolationKind::MissingHeartbeat,
            phase: "initial".to_owned(),
            frame_index: None,
            detail: "expected at least one `: comment` heartbeat frame".to_owned(),
        });
    }

    SseStepValidation {
        step_id: step.id.clone(),
        passed: violations.is_empty(),
        violations,
    }
}

fn validate_phase_frames(
    step: &SseProbeStep,
    phase: &str,
    frames: &[SseFrame],
    violations: &mut Vec<SseViolation>,
) {
    let mut saw_terminal = false;
    let mut prev_id: Option<&str> = None;

    for (idx, frame) in frames.iter().enumerate() {
        if frame.is_heartbeat {
            continue;
        }

        if saw_terminal {
            violations.push(SseViolation {
                kind: SseViolationKind::TrailingFrameAfterTerminal,
                phase: phase.to_owned(),
                frame_index: Some(idx),
                detail: format!(
                    "non-heartbeat event `{}` arrived after terminal event",
                    frame.event
                ),
            });
        }

        if step.terminal_events.iter().any(|t| t == &frame.event) {
            saw_terminal = true;
        }

        if step.id_ordering == SseIdOrdering::Monotonic {
            if frame.event == "reset" {
                prev_id = None;
            }
            if let Some(id) = frame.id.as_deref() {
                if let Some(prev) = prev_id
                    && compare_event_ids(id, prev) == Ordering::Less
                {
                    violations.push(SseViolation {
                        kind: SseViolationKind::NonMonotonicId,
                        phase: phase.to_owned(),
                        frame_index: Some(idx),
                        detail: format!("event id {id:?} decreased below previous id {prev:?}"),
                    });
                }
                prev_id = Some(id);
            }
        }
    }
}

fn compare_event_ids(a: &str, b: &str) -> Ordering {
    match (a.parse::<i128>(), b.parse::<i128>()) {
        (Ok(na), Ok(nb)) => na.cmp(&nb),
        _ => a.cmp(b),
    }
}

/// Validate both original and ported streams and compare them differentially.
#[must_use]
pub fn compare_sse_streams(
    step: &SseProbeStep,
    orig: &CapturedSseStream,
    port: &CapturedSseStream,
    ignore_heartbeats: bool,
) -> SseStepDiff {
    let orig_violations = validate_captured_stream(step, orig).violations;
    let port_violations = validate_captured_stream(step, port).violations;
    let mut diff_violations = Vec::new();

    compare_phase_frames(
        "initial",
        step.payload_mode,
        ignore_heartbeats,
        &orig.frames,
        &port.frames,
        &mut diff_violations,
    );

    match (&orig.reconnect, &port.reconnect) {
        (None, None) => {}
        (Some(o_rec), Some(p_rec)) => {
            if o_rec.status != p_rec.status {
                diff_violations.push(SseViolation {
                    kind: SseViolationKind::ReconnectStatusMismatch,
                    phase: "reconnect".to_owned(),
                    frame_index: None,
                    detail: format!(
                        "reconnect status mismatch: original {}, ported {}",
                        o_rec.status, p_rec.status
                    ),
                });
            }
            if o_rec.sent_last_event_id != p_rec.sent_last_event_id {
                diff_violations.push(SseViolation {
                    kind: SseViolationKind::MissingLastEventIdHeader,
                    phase: "reconnect".to_owned(),
                    frame_index: None,
                    detail: format!(
                        "reconnect Last-Event-ID mismatch: original {:?}, ported {:?}",
                        o_rec.sent_last_event_id, p_rec.sent_last_event_id
                    ),
                });
            }
            compare_phase_frames(
                "reconnect",
                step.payload_mode,
                ignore_heartbeats,
                &o_rec.frames,
                &p_rec.frames,
                &mut diff_violations,
            );
        }
        (Some(_), None) | (None, Some(_)) => {
            diff_violations.push(SseViolation {
                kind: SseViolationKind::ReconnectStreamMismatch,
                phase: "reconnect".to_owned(),
                frame_index: None,
                detail: format!(
                    "reconnect capture presence mismatch: original={}, ported={}",
                    orig.reconnect.is_some(),
                    port.reconnect.is_some()
                ),
            });
        }
    }

    let passed =
        orig_violations.is_empty() && port_violations.is_empty() && diff_violations.is_empty();

    SseStepDiff {
        step_id: step.id.clone(),
        passed,
        orig_violations,
        port_violations,
        diff_violations,
    }
}

fn compare_phase_frames(
    phase: &str,
    payload_mode: SsePayloadMode,
    ignore_heartbeats: bool,
    orig: &[SseFrame],
    port: &[SseFrame],
    violations: &mut Vec<SseViolation>,
) {
    let orig_norm: Vec<&SseFrame> = orig
        .iter()
        .filter(|f| !ignore_heartbeats || !f.is_heartbeat)
        .collect();
    let port_norm: Vec<&SseFrame> = port
        .iter()
        .filter(|f| !ignore_heartbeats || !f.is_heartbeat)
        .collect();

    if orig_norm.len() != port_norm.len() {
        violations.push(SseViolation {
            kind: SseViolationKind::FrameCountMismatch,
            phase: phase.to_owned(),
            frame_index: None,
            detail: format!(
                "frame count mismatch: original {}, ported {}",
                orig_norm.len(),
                port_norm.len()
            ),
        });
    }

    for (idx, (o, p)) in orig_norm.iter().zip(port_norm.iter()).enumerate() {
        if o.is_heartbeat != p.is_heartbeat {
            violations.push(SseViolation {
                kind: SseViolationKind::HeartbeatMismatch,
                phase: phase.to_owned(),
                frame_index: Some(idx),
                detail: format!(
                    "heartbeat flag mismatch: original={}, ported={}",
                    o.is_heartbeat, p.is_heartbeat
                ),
            });
            continue;
        }
        if o.is_heartbeat {
            if o.comment != p.comment {
                violations.push(SseViolation {
                    kind: SseViolationKind::HeartbeatMismatch,
                    phase: phase.to_owned(),
                    frame_index: Some(idx),
                    detail: format!(
                        "heartbeat comment mismatch: original {:?}, ported {:?}",
                        o.comment, p.comment
                    ),
                });
            }
            continue;
        }
        if o.event != p.event {
            violations.push(SseViolation {
                kind: SseViolationKind::FrameEventMismatch,
                phase: phase.to_owned(),
                frame_index: Some(idx),
                detail: format!(
                    "event mismatch: original {:?}, ported {:?}",
                    o.event, p.event
                ),
            });
        }
        if o.id != p.id {
            violations.push(SseViolation {
                kind: SseViolationKind::FrameIdMismatch,
                phase: phase.to_owned(),
                frame_index: Some(idx),
                detail: format!("id mismatch: original {:?}, ported {:?}", o.id, p.id),
            });
        }
        if let Some(detail) = compare_payload(payload_mode, &o.data, &p.data) {
            violations.push(SseViolation {
                kind: SseViolationKind::FramePayloadMismatch,
                phase: phase.to_owned(),
                frame_index: Some(idx),
                detail,
            });
        }
    }
}

fn compare_payload(mode: SsePayloadMode, orig: &str, port: &str) -> Option<String> {
    match mode {
        SsePayloadMode::Exact => {
            if orig == port {
                None
            } else {
                Some("exact payload bytes differ".to_owned())
            }
        }
        SsePayloadMode::CanonicalJson => {
            let orig_val = match serde_json::from_str::<Value>(orig) {
                Ok(v) => canonicalize_json(v),
                Err(err) => return Some(format!("invalid JSON in original payload: {err}")),
            };
            let port_val = match serde_json::from_str::<Value>(port) {
                Ok(v) => canonicalize_json(v),
                Err(err) => return Some(format!("invalid JSON in ported payload: {err}")),
            };
            if orig_val == port_val {
                None
            } else {
                Some("canonical JSON payload differs".to_owned())
            }
        }
    }
}

/// Compare two parallel capture slices produced from `plan`.
#[must_use]
pub fn compare_sse_reports(
    plan: &SseProbePlan,
    orig: &[CapturedSseStream],
    port: &[CapturedSseStream],
) -> SseCompareReport {
    let mut steps = Vec::with_capacity(plan.steps.len());
    for (idx, step) in plan.steps.iter().enumerate() {
        match (orig.get(idx), port.get(idx)) {
            (Some(o), Some(p)) => {
                steps.push(compare_sse_streams(step, o, p, plan.ignore_heartbeats));
            }
            (o, p) => {
                steps.push(SseStepDiff {
                    step_id: step.id.clone(),
                    passed: false,
                    orig_violations: if o.is_none() {
                        vec![SseViolation {
                            kind: SseViolationKind::FrameCountMismatch,
                            phase: "initial".to_owned(),
                            frame_index: None,
                            detail: format!("missing original capture for step `{}`", step.id),
                        }]
                    } else {
                        Vec::new()
                    },
                    port_violations: if p.is_none() {
                        vec![SseViolation {
                            kind: SseViolationKind::FrameCountMismatch,
                            phase: "initial".to_owned(),
                            frame_index: None,
                            detail: format!("missing ported capture for step `{}`", step.id),
                        }]
                    } else {
                        Vec::new()
                    },
                    diff_violations: Vec::new(),
                });
            }
        }
    }
    let total_steps = steps.len();
    let passed_steps = steps.iter().filter(|s| s.passed).count();
    let failed_steps = total_steps - passed_steps;
    SseCompareReport {
        total_steps,
        passed_steps,
        failed_steps,
        all_passed: failed_steps == 0,
        steps,
    }
}

/// Reconcile a single SSE step diff against prior [`Evidence`] using Nasca's
/// monotone [`apply_probe`] rule. Any mismatch or violation preserves
/// `previous` and sets `requeue = true`.
#[must_use]
pub fn reconcile_sse_step(previous: Evidence, diff: &SseStepDiff) -> SseReconcileOutcome {
    let confirmed = diff.passed;
    let next = apply_probe(confirmed, previous);
    let mut violations = Vec::new();
    if !confirmed {
        violations.extend(diff.orig_violations.iter().cloned());
        violations.extend(diff.port_violations.iter().cloned());
        violations.extend(diff.diff_violations.iter().cloned());
    }
    SseReconcileOutcome {
        step_id: diff.step_id.clone(),
        confirmed,
        previous,
        next,
        previous_label: previous.as_str(),
        next_label: next.as_str(),
        requeue: !confirmed,
        violations,
    }
}

/// Reconcile every step in an [`SseCompareReport`] against `existing` grades
/// (defaulting missing step IDs to [`Evidence::Cited`]).
#[must_use]
pub fn reconcile_sse_report(
    existing: &BTreeMap<String, Evidence>,
    report: &SseCompareReport,
) -> Vec<SseReconcileOutcome> {
    report
        .steps
        .iter()
        .map(|diff| {
            let prev = existing
                .get(&diff.step_id)
                .copied()
                .unwrap_or(Evidence::Cited);
            reconcile_sse_step(prev, diff)
        })
        .collect()
}
