use super::*;
use crate::core::sse_contract::{
    ModelIdOrdering, ModelSseDelta, ModelSseDeltaTarget, ModelSseEventSpec, ModelSseEventView,
    ModelSseFingerprint, ModelSseFrame, ModelSseStreamSpec, ModelSseViolation,
    model_compare_sse_streams, model_diff_sse_fingerprints, model_normalize_frames,
    model_sse_fingerprint, model_validate_sse_stream,
};

fn parse_id_ordering(value: &Value) -> ModelIdOrdering {
    match expect_str(value, "ModelIdOrdering") {
        "none" => ModelIdOrdering::None,
        "monotonic" => ModelIdOrdering::Monotonic,
        other => panic!("unknown ModelIdOrdering {other:?}"),
    }
}

fn encode_id_ordering(ordering: ModelIdOrdering) -> Value {
    json!(match ordering {
        ModelIdOrdering::None => "none",
        ModelIdOrdering::Monotonic => "monotonic",
    })
}

fn parse_event_spec(value: &Value) -> ModelSseEventSpec {
    let obj = expect_object(value, "ModelSseEventSpec");
    ModelSseEventSpec {
        name: expect_u64(get(obj, "name", "ModelSseEventSpec"), "name"),
        payload_schema: parse_opt_nat(
            get(obj, "payloadSchema", "ModelSseEventSpec"),
            "payloadSchema",
        ),
        terminal: expect_bool(get(obj, "terminal", "ModelSseEventSpec"), "terminal"),
        reset: expect_bool(get(obj, "reset", "ModelSseEventSpec"), "reset"),
        description_prose: expect_u64(
            get(obj, "descriptionProse", "ModelSseEventSpec"),
            "descriptionProse",
        ),
    }
}

fn parse_stream_spec(value: &Value) -> ModelSseStreamSpec {
    let obj = expect_object(value, "ModelSseStreamSpec");
    ModelSseStreamSpec {
        events: parse_vec(
            get(obj, "events", "ModelSseStreamSpec"),
            "events",
            parse_event_spec,
        ),
        id_ordering: parse_id_ordering(get(obj, "idOrdering", "ModelSseStreamSpec")),
        last_event_id_reconnect: expect_bool(
            get(obj, "lastEventIdReconnect", "ModelSseStreamSpec"),
            "lastEventIdReconnect",
        ),
        heartbeat_comment: parse_opt_nat(
            get(obj, "heartbeatComment", "ModelSseStreamSpec"),
            "heartbeatComment",
        ),
        description_prose: expect_u64(
            get(obj, "descriptionProse", "ModelSseStreamSpec"),
            "descriptionProse",
        ),
    }
}

fn parse_event_view(value: &Value) -> ModelSseEventView {
    let obj = expect_object(value, "ModelSseEventView");
    ModelSseEventView {
        name: expect_u64(get(obj, "name", "ModelSseEventView"), "name"),
        payload_schema: parse_opt_nat(
            get(obj, "payloadSchema", "ModelSseEventView"),
            "payloadSchema",
        ),
        terminal: expect_bool(get(obj, "terminal", "ModelSseEventView"), "terminal"),
        reset: expect_bool(get(obj, "reset", "ModelSseEventView"), "reset"),
    }
}

fn encode_event_view(ev: &ModelSseEventView) -> Value {
    json!({
        "name": ev.name,
        "payloadSchema": encode_opt_nat(ev.payload_schema),
        "terminal": ev.terminal,
        "reset": ev.reset,
    })
}

fn parse_sse_fingerprint(value: &Value) -> ModelSseFingerprint {
    let obj = expect_object(value, "ModelSseFingerprint");
    ModelSseFingerprint {
        events: parse_vec(
            get(obj, "events", "ModelSseFingerprint"),
            "events",
            parse_event_view,
        ),
        id_ordering: parse_id_ordering(get(obj, "idOrdering", "ModelSseFingerprint")),
        last_event_id_reconnect: expect_bool(
            get(obj, "lastEventIdReconnect", "ModelSseFingerprint"),
            "lastEventIdReconnect",
        ),
        heartbeat_comment: parse_opt_nat(
            get(obj, "heartbeatComment", "ModelSseFingerprint"),
            "heartbeatComment",
        ),
    }
}

fn encode_sse_fingerprint(fp: &ModelSseFingerprint) -> Value {
    json!({
        "events": fp.events.iter().map(encode_event_view).collect::<Vec<_>>(),
        "idOrdering": encode_id_ordering(fp.id_ordering),
        "lastEventIdReconnect": fp.last_event_id_reconnect,
        "heartbeatComment": encode_opt_nat(fp.heartbeat_comment),
    })
}

fn parse_delta_target(value: &Value) -> ModelSseDeltaTarget {
    if let Some(s) = value.as_str() {
        return match s {
            "idOrdering" => ModelSseDeltaTarget::IdOrdering,
            "lastEventIdReconnect" => ModelSseDeltaTarget::LastEventIdReconnect,
            "heartbeatComment" => ModelSseDeltaTarget::HeartbeatComment,
            other => panic!("unknown ModelSseDeltaTarget {other:?}"),
        };
    }
    let arr = expect_array(value, "ModelSseDeltaTarget");
    assert_eq!(arr.len(), 2, "event delta target must have 2 elements");
    assert_eq!(expect_str(&arr[0], "ModelSseDeltaTarget tag"), "event");
    ModelSseDeltaTarget::Event(expect_u64(&arr[1], "event name"))
}

fn encode_delta_target(target: &ModelSseDeltaTarget) -> Value {
    match target {
        ModelSseDeltaTarget::Event(name) => json!(["event", name]),
        ModelSseDeltaTarget::IdOrdering => json!("idOrdering"),
        ModelSseDeltaTarget::LastEventIdReconnect => json!("lastEventIdReconnect"),
        ModelSseDeltaTarget::HeartbeatComment => json!("heartbeatComment"),
    }
}

fn parse_sse_delta(value: &Value) -> ModelSseDelta {
    let obj = expect_object(value, "ModelSseDelta");
    ModelSseDelta {
        delta_class: parse_delta_class(get(obj, "deltaClass", "ModelSseDelta")),
        target: parse_delta_target(get(obj, "target", "ModelSseDelta")),
    }
}

fn encode_sse_delta(delta: &ModelSseDelta) -> Value {
    let class = match delta.delta_class {
        FingerprintDeltaClass::Added => "added",
        FingerprintDeltaClass::Missing => "missing",
        FingerprintDeltaClass::Changed => "changed",
    };
    json!({
        "deltaClass": class,
        "target": encode_delta_target(&delta.target),
    })
}

fn parse_frame(value: &Value) -> ModelSseFrame {
    let obj = expect_object(value, "ModelSseFrame");
    ModelSseFrame {
        event_name: expect_u64(get(obj, "eventName", "ModelSseFrame"), "eventName"),
        id: parse_opt_nat(get(obj, "id", "ModelSseFrame"), "id"),
        data_hash: expect_u64(get(obj, "dataHash", "ModelSseFrame"), "dataHash"),
        is_heartbeat: expect_bool(get(obj, "isHeartbeat", "ModelSseFrame"), "isHeartbeat"),
    }
}

fn encode_frame(frame: &ModelSseFrame) -> Value {
    json!({
        "eventName": frame.event_name,
        "id": encode_opt_nat(frame.id),
        "dataHash": frame.data_hash,
        "isHeartbeat": frame.is_heartbeat,
    })
}

fn parse_violation(value: &Value) -> ModelSseViolation {
    match expect_str(value, "ModelSseViolation") {
        "nonMonotonicId" => ModelSseViolation::NonMonotonicId,
        "undeclaredEvent" => ModelSseViolation::UndeclaredEvent,
        "eventAfterTerminal" => ModelSseViolation::EventAfterTerminal,
        "frameCountMismatch" => ModelSseViolation::FrameCountMismatch,
        "frameEventMismatch" => ModelSseViolation::FrameEventMismatch,
        "framePayloadMismatch" => ModelSseViolation::FramePayloadMismatch,
        "frameIdMismatch" => ModelSseViolation::FrameIdMismatch,
        other => panic!("unknown ModelSseViolation {other:?}"),
    }
}

fn encode_violation(v: &ModelSseViolation) -> Value {
    json!(match v {
        ModelSseViolation::NonMonotonicId => "nonMonotonicId",
        ModelSseViolation::UndeclaredEvent => "undeclaredEvent",
        ModelSseViolation::EventAfterTerminal => "eventAfterTerminal",
        ModelSseViolation::FrameCountMismatch => "frameCountMismatch",
        ModelSseViolation::FrameEventMismatch => "frameEventMismatch",
        ModelSseViolation::FramePayloadMismatch => "framePayloadMismatch",
        ModelSseViolation::FrameIdMismatch => "frameIdMismatch",
    })
}

pub(super) fn replay_arm(model: &str, rust_name: &str, cases: &[Value]) -> Option<usize> {
    let count = match (model, rust_name) {
        ("SseContract", "model_sse_fingerprint") => replay(
            model,
            rust_name,
            cases,
            parse_stream_spec,
            |spec| model_sse_fingerprint(&spec),
            parse_sse_fingerprint,
            encode_sse_fingerprint,
        ),
        ("SseContract", "model_diff_sse_fingerprints") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "diffSseFingerprints input");
                (
                    parse_sse_fingerprint(get(obj, "from", "diffSseFingerprints")),
                    parse_sse_fingerprint(get(obj, "to", "diffSseFingerprints")),
                )
            },
            |(from, to)| model_diff_sse_fingerprints(&from, &to),
            |v| parse_vec(v, "ModelSseDelta list", parse_sse_delta),
            |deltas| json!(deltas.iter().map(encode_sse_delta).collect::<Vec<_>>()),
        ),
        ("SseContract", "model_validate_sse_stream") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "validateSseStream input");
                (
                    parse_stream_spec(get(obj, "spec", "validateSseStream")),
                    parse_vec(
                        get(obj, "frames", "validateSseStream"),
                        "frames",
                        parse_frame,
                    ),
                )
            },
            |(spec, frames)| model_validate_sse_stream(&spec, &frames),
            |v| parse_vec(v, "ModelSseViolation list", parse_violation),
            |vs| json!(vs.iter().map(encode_violation).collect::<Vec<_>>()),
        ),
        ("SseContract", "model_normalize_frames") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "normalizeFrames input");
                (
                    expect_bool(
                        get(obj, "ignoreHeartbeats", "normalizeFrames"),
                        "ignoreHeartbeats",
                    ),
                    parse_vec(get(obj, "frames", "normalizeFrames"), "frames", parse_frame),
                )
            },
            |(ignore, frames)| model_normalize_frames(ignore, &frames),
            |v| parse_vec(v, "ModelSseFrame list", parse_frame),
            |frames| json!(frames.iter().map(encode_frame).collect::<Vec<_>>()),
        ),
        ("SseContract", "model_compare_sse_streams") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "compareSseStreams input");
                (
                    expect_bool(
                        get(obj, "ignoreHeartbeats", "compareSseStreams"),
                        "ignoreHeartbeats",
                    ),
                    parse_vec(
                        get(obj, "origFrames", "compareSseStreams"),
                        "origFrames",
                        parse_frame,
                    ),
                    parse_vec(
                        get(obj, "portFrames", "compareSseStreams"),
                        "portFrames",
                        parse_frame,
                    ),
                )
            },
            |(ignore, orig, port)| model_compare_sse_streams(ignore, &orig, &port),
            |v| parse_vec(v, "ModelSseViolation list", parse_violation),
            |vs| json!(vs.iter().map(encode_violation).collect::<Vec<_>>()),
        ),
        _ => return None,
    };
    Some(count)
}
