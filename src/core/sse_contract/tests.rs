use super::*;
use crate::core::fragment::{Citation, PropertyDraft, SchemaType};
use std::collections::BTreeMap;

fn sample_citation(snippet: &str) -> Citation {
    Citation {
        file: "server.go".to_owned(),
        start_line: 10,
        end_line: 10,
        snippet: snippet.to_owned(),
    }
}

fn sample_event(name: &str) -> SseEventDraft {
    SseEventDraft {
        name: name.to_owned(),
        schema_ref: None,
        properties: BTreeMap::new(),
        terminal: false,
        reset: false,
        description: None,
        citation: sample_citation(&format!("fmt.Fprintf(w, \"event: {name}\\n\")")),
    }
}

fn sample_stream() -> SseStreamDraft {
    SseStreamDraft {
        events: vec![sample_event("progress")],
        id_ordering: SseIdOrdering::Monotonic,
        last_event_id_reconnect: false,
        heartbeat: None,
        reconnect_citation: None,
        description: None,
    }
}

#[test]
fn event_stream_media_type_ignores_parameters_and_case() {
    assert!(is_event_stream_media_type("text/event-stream"));
    assert!(is_event_stream_media_type(
        "text/event-stream; charset=utf-8"
    ));
    assert!(is_event_stream_media_type(
        "TEXT/EVENT-STREAM ; charset=UTF-8"
    ));
    assert!(!is_event_stream_media_type("application/json"));
    assert!(!is_event_stream_media_type("text/event-stream-extra"));
}

#[test]
fn validate_accepts_minimal_valid_stream() {
    assert!(sample_stream().validate_at("responses.200.sse").is_ok());
}

#[test]
fn validate_rejects_empty_events() {
    let mut stream = sample_stream();
    stream.events.clear();
    let err = stream.validate_at("responses.200.sse").unwrap_err();
    assert!(err.to_string().contains("non-empty"));
}

#[test]
fn validate_rejects_duplicate_event_names() {
    let mut stream = sample_stream();
    stream.events.push(sample_event("progress"));
    let err = stream.validate_at("responses.200.sse").unwrap_err();
    assert!(err.to_string().contains("duplicate SSE event name"));
}

#[test]
fn validate_rejects_conflicting_schema_ref_and_properties() {
    let mut stream = sample_stream();
    stream.events[0].schema_ref = Some("ProgressPayload".to_owned());
    stream.events[0].properties.insert(
        "pct".to_owned(),
        PropertyDraft {
            schema_type: SchemaType::Integer,
            format: None,
            schema_ref: None,
            required: true,
            nullable: false,
            constraints: Default::default(),
            pattern: None,
            citation: sample_citation("pct"),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        },
    );
    let err = stream.validate_at("responses.200.sse").unwrap_err();
    assert!(
        err.to_string()
            .contains("both schema_ref and inline properties")
    );
}

#[test]
fn validate_requires_reconnect_citation_when_enabled() {
    let mut stream = sample_stream();
    stream.last_event_id_reconnect = true;
    let err = stream.validate_at("responses.200.sse").unwrap_err();
    assert!(err.to_string().contains("reconnect_citation"));

    stream.reconnect_citation = Some(sample_citation("r.Header.Get(\"Last-Event-ID\")"));
    assert!(stream.validate_at("responses.200.sse").is_ok());
}

#[test]
fn validate_checks_heartbeat_comment_and_citation() {
    let mut stream = sample_stream();
    stream.heartbeat = Some(SseHeartbeatDraft {
        comment: "  ".to_owned(),
        citation: sample_citation(": ping"),
    });
    assert!(stream.validate_at("responses.200.sse").is_err());

    stream.heartbeat = Some(SseHeartbeatDraft {
        comment: ": ping".to_owned(),
        citation: sample_citation(": ping"),
    });
    assert!(stream.validate_at("responses.200.sse").is_ok());
}
