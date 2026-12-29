//! Rule-for-rule Rust mirror of `formal/NascaProofs/SseContract.lean`.

use crate::core::fingerprint::FingerprintDeltaClass;

/// Event ID ordering guarantee declared by an SSE stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelIdOrdering {
    /// No monotonic ordering guarantee on frame IDs.
    None,
    /// Non-heartbeat frame IDs must be non-decreasing.
    Monotonic,
}

/// Abstract specification of a single SSE event type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSseEventSpec {
    /// Opaque event name identity.
    pub name: u64,
    /// Optional opaque payload schema identity.
    pub payload_schema: Option<u64>,
    /// Whether observing this event ends the logical stream.
    pub terminal: bool,
    /// Whether observing this event resets monotonic ID state (wire prober).
    pub reset: bool,
    /// Opaque prose description (stripped by fingerprinting).
    pub description_prose: u64,
}

/// Abstract specification of an SSE stream contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSseStreamSpec {
    /// Declared events in source order.
    pub events: Vec<ModelSseEventSpec>,
    /// Event ID ordering guarantee.
    pub id_ordering: ModelIdOrdering,
    /// Whether the endpoint supports `Last-Event-ID` reconnect.
    pub last_event_id_reconnect: bool,
    /// Optional opaque heartbeat comment template.
    pub heartbeat_comment: Option<u64>,
    /// Opaque prose description (stripped by fingerprinting).
    pub description_prose: u64,
}

/// Canonical prose-free view of an SSE event specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSseEventView {
    /// Opaque event name identity.
    pub name: u64,
    /// Optional opaque payload schema identity.
    pub payload_schema: Option<u64>,
    /// Whether observing this event ends the logical stream.
    pub terminal: bool,
    /// Whether observing this event resets monotonic ID state.
    pub reset: bool,
}

/// Canonical prose-free structural fingerprint of an SSE stream contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSseFingerprint {
    /// Deduplicated (keep-first) event views sorted strictly ascending by `name`.
    pub events: Vec<ModelSseEventView>,
    /// Event ID ordering guarantee.
    pub id_ordering: ModelIdOrdering,
    /// Whether the endpoint supports `Last-Event-ID` reconnect.
    pub last_event_id_reconnect: bool,
    /// Optional opaque heartbeat comment template.
    pub heartbeat_comment: Option<u64>,
}

/// Target element identified by an SSE structural delta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelSseDeltaTarget {
    /// A specific event name (or `0` for the non-empty list-diff fallback).
    Event(u64),
    /// The `idOrdering` guarantee.
    IdOrdering,
    /// The `lastEventIdReconnect` flag.
    LastEventIdReconnect,
    /// The `heartbeatComment` template.
    HeartbeatComment,
}

/// One structural delta between two SSE fingerprints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSseDelta {
    /// Whether the element was added, missing, or changed.
    pub delta_class: FingerprintDeltaClass,
    /// Which structural element changed.
    pub target: ModelSseDeltaTarget,
}

/// One abstract captured SSE frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSseFrame {
    /// Opaque event name identity.
    pub event_name: u64,
    /// Optional opaque numeric frame ID.
    pub id: Option<u64>,
    /// Opaque hash of canonical frame payload data.
    pub data_hash: u64,
    /// Whether this frame is a heartbeat comment frame.
    pub is_heartbeat: bool,
}

/// Validation or differential comparison violation on SSE frame streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelSseViolation {
    /// A frame ID decreased while `idOrdering == Monotonic`.
    NonMonotonicId,
    /// A non-heartbeat frame named an undeclared event.
    UndeclaredEvent,
    /// A non-heartbeat frame arrived after a terminal event.
    EventAfterTerminal,
    /// Original and ported normalized streams have different frame counts.
    FrameCountMismatch,
    /// Aligned frames disagree on `is_heartbeat` or `event_name`.
    FrameEventMismatch,
    /// Aligned frames disagree on `data_hash`.
    FramePayloadMismatch,
    /// Aligned frames disagree on `id`.
    FrameIdMismatch,
}

fn canonical_event(ev: &ModelSseEventSpec) -> ModelSseEventView {
    ModelSseEventView {
        name: ev.name,
        payload_schema: ev.payload_schema,
        terminal: ev.terminal,
        reset: ev.reset,
    }
}

fn insert_event_view(acc: &mut Vec<ModelSseEventView>, item: ModelSseEventView) {
    let mut index = 0;
    while index < acc.len() {
        if item.name < acc[index].name {
            acc.insert(index, item);
            return;
        }
        if acc[index].name == item.name {
            // Keep existing (earlier) entry on duplicate name.
            return;
        }
        index += 1;
    }
    acc.push(item);
}

fn canonical_events(events: &[ModelSseEventSpec]) -> Vec<ModelSseEventView> {
    let mut acc = Vec::new();
    for ev in events {
        insert_event_view(&mut acc, canonical_event(ev));
    }
    acc
}

/// Build the canonical prose-free structural fingerprint of an SSE stream.
///
/// Mirrors `sseFingerprint` in `formal/NascaProofs/SseContract.lean`.
#[must_use]
pub fn model_sse_fingerprint(spec: &ModelSseStreamSpec) -> ModelSseFingerprint {
    ModelSseFingerprint {
        events: canonical_events(&spec.events),
        id_ordering: spec.id_ordering,
        last_event_id_reconnect: spec.last_event_id_reconnect,
        heartbeat_comment: spec.heartbeat_comment,
    }
}

fn has_event_name(name: u64, events: &[ModelSseEventView]) -> bool {
    events.iter().any(|ev| ev.name == name)
}

fn find_event_by_name(name: u64, events: &[ModelSseEventView]) -> Option<&ModelSseEventView> {
    events.iter().find(|ev| ev.name == name)
}

fn diff_events(
    from_events: &[ModelSseEventView],
    to_events: &[ModelSseEventView],
) -> Vec<ModelSseDelta> {
    if from_events == to_events {
        return Vec::new();
    }
    let mut deltas = Vec::new();
    for ev in from_events {
        if !has_event_name(ev.name, to_events) {
            deltas.push(ModelSseDelta {
                delta_class: FingerprintDeltaClass::Missing,
                target: ModelSseDeltaTarget::Event(ev.name),
            });
        }
    }
    for ev in to_events {
        if !has_event_name(ev.name, from_events) {
            deltas.push(ModelSseDelta {
                delta_class: FingerprintDeltaClass::Added,
                target: ModelSseDeltaTarget::Event(ev.name),
            });
        }
    }
    for ev in from_events {
        if let Some(candidate) = find_event_by_name(ev.name, to_events)
            && candidate != ev
        {
            deltas.push(ModelSseDelta {
                delta_class: FingerprintDeltaClass::Changed,
                target: ModelSseDeltaTarget::Event(ev.name),
            });
        }
    }
    if deltas.is_empty() {
        deltas.push(ModelSseDelta {
            delta_class: FingerprintDeltaClass::Changed,
            target: ModelSseDeltaTarget::Event(0),
        });
    }
    deltas
}

/// Diff two SSE fingerprints deterministically into classified deltas.
///
/// Mirrors `diffSseFingerprints` in `formal/NascaProofs/SseContract.lean`.
#[must_use]
pub fn model_diff_sse_fingerprints(
    from: &ModelSseFingerprint,
    to: &ModelSseFingerprint,
) -> Vec<ModelSseDelta> {
    let mut deltas = diff_events(&from.events, &to.events);
    if from.id_ordering != to.id_ordering {
        deltas.push(ModelSseDelta {
            delta_class: FingerprintDeltaClass::Changed,
            target: ModelSseDeltaTarget::IdOrdering,
        });
    }
    if from.last_event_id_reconnect != to.last_event_id_reconnect {
        deltas.push(ModelSseDelta {
            delta_class: FingerprintDeltaClass::Changed,
            target: ModelSseDeltaTarget::LastEventIdReconnect,
        });
    }
    if from.heartbeat_comment != to.heartbeat_comment {
        let delta_class = match (from.heartbeat_comment, to.heartbeat_comment) {
            (None, Some(_)) => FingerprintDeltaClass::Added,
            (Some(_), None) => FingerprintDeltaClass::Missing,
            _ => FingerprintDeltaClass::Changed,
        };
        deltas.push(ModelSseDelta {
            delta_class,
            target: ModelSseDeltaTarget::HeartbeatComment,
        });
    }
    deltas
}

fn find_spec_event(name: u64, events: &[ModelSseEventSpec]) -> Option<&ModelSseEventSpec> {
    events.iter().find(|ev| ev.name == name)
}

/// Validate a captured SSE frame stream against `spec`.
///
/// Mirrors `validateSseStream` in `formal/NascaProofs/SseContract.lean`.
#[must_use]
pub fn model_validate_sse_stream(
    spec: &ModelSseStreamSpec,
    frames: &[ModelSseFrame],
) -> Vec<ModelSseViolation> {
    let mut violations = Vec::new();
    let mut last_id: Option<u64> = None;
    let mut seen_terminal = false;
    for frame in frames {
        if frame.is_heartbeat {
            continue;
        }
        if seen_terminal {
            violations.push(ModelSseViolation::EventAfterTerminal);
        }
        let spec_event = find_spec_event(frame.event_name, &spec.events);
        if spec_event.is_none() {
            violations.push(ModelSseViolation::UndeclaredEvent);
        }
        if let (ModelIdOrdering::Monotonic, Some(prev), Some(curr)) =
            (spec.id_ordering, last_id, frame.id)
            && curr < prev
        {
            violations.push(ModelSseViolation::NonMonotonicId);
        }
        if let Some(curr) = frame.id {
            last_id = Some(last_id.map_or(curr, |prev| prev.max(curr)));
        }
        if let Some(ev) = spec_event {
            seen_terminal |= ev.terminal;
        }
    }
    violations
}

/// Optionally drop heartbeat frames prior to stream comparison.
///
/// Mirrors `normalizeFrames` in `formal/NascaProofs/SseContract.lean`.
#[must_use]
pub fn model_normalize_frames(
    ignore_heartbeats: bool,
    frames: &[ModelSseFrame],
) -> Vec<ModelSseFrame> {
    if ignore_heartbeats {
        frames.iter().filter(|f| !f.is_heartbeat).cloned().collect()
    } else {
        frames.to_vec()
    }
}

fn compare_frame(orig: &ModelSseFrame, port: &ModelSseFrame, out: &mut Vec<ModelSseViolation>) {
    if orig.is_heartbeat != port.is_heartbeat || orig.event_name != port.event_name {
        out.push(ModelSseViolation::FrameEventMismatch);
    }
    if orig.data_hash != port.data_hash {
        out.push(ModelSseViolation::FramePayloadMismatch);
    }
    if orig.id != port.id {
        out.push(ModelSseViolation::FrameIdMismatch);
    }
}

/// Differentially compare original and ported SSE frame streams after
/// optional heartbeat normalization.
///
/// Mirrors `compareSseStreams` in `formal/NascaProofs/SseContract.lean`.
#[must_use]
pub fn model_compare_sse_streams(
    ignore_heartbeats: bool,
    orig_frames: &[ModelSseFrame],
    port_frames: &[ModelSseFrame],
) -> Vec<ModelSseViolation> {
    let orig = model_normalize_frames(ignore_heartbeats, orig_frames);
    let port = model_normalize_frames(ignore_heartbeats, port_frames);
    let mut violations = Vec::new();
    let shared = orig.len().min(port.len());
    for i in 0..shared {
        compare_frame(&orig[i], &port[i], &mut violations);
    }
    if orig.len() != port.len() {
        violations.push(ModelSseViolation::FrameCountMismatch);
    }
    violations
}
