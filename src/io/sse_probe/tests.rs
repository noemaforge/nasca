use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::core::evidence::Evidence;
use crate::io::probe_runner::BaseUrlPolicy;

use super::SseProbeError;
use super::client::{
    CapturedSseStream, SseClientOptions, SseReconnectCapture, SseStopReason, execute_sse_step,
};
use super::compare::{
    SseViolationKind, compare_sse_streams, reconcile_sse_step, validate_captured_stream,
};
use super::parser::{SseParseError, SseParser, parse_sse_bytes};
use super::plan::{
    DEFAULT_EXPECT_STATUS, DEFAULT_MAX_FRAMES, DEFAULT_STREAM_TIMEOUT_MS, SseIdOrdering,
    SsePayloadMode, SseProbePlan, SseProbeStep, parse_sse_probe_plan,
};

struct MockRequest {
    last_event_id: Option<String>,
}

fn spawn_sse_server<F>(max_requests: usize, handler: F) -> (String, thread::JoinHandle<()>)
where
    F: Fn(usize, &MockRequest, &mut std::net::TcpStream) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock SSE server");
    let addr = listener.local_addr().expect("local addr");
    let handler = Arc::new(handler);
    let handle = thread::spawn(move || {
        for req_idx in 0..max_requests {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let req = read_mock_request(&stream);
            handler(req_idx, &req, &mut stream);
            let _ = stream.flush();
        }
    });
    (format!("http://{addr}"), handle)
}

fn read_mock_request(stream: &std::net::TcpStream) -> MockRequest {
    let mut reader = BufReader::new(stream);
    let mut last_event_id = None;
    let mut line = String::new();
    while let Ok(n) = reader.read_line(&mut line) {
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("last-event-id")
        {
            last_event_id = Some(value.trim().to_owned());
        }
        line.clear();
    }
    MockRequest { last_event_id }
}

fn write_sse_response(stream: &mut std::net::TcpStream, status: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}"
    );
    let _ = stream.write_all(resp.as_bytes());
}

fn base_plan(step: SseProbeStep) -> SseProbePlan {
    SseProbePlan {
        base_url: None,
        stream_timeout_ms: 2_000,
        max_frames: 50,
        ignore_heartbeats: false,
        steps: vec![step],
    }
}

fn default_step(id: &str, path: &str) -> SseProbeStep {
    SseProbeStep {
        id: id.to_owned(),
        method: "GET".to_owned(),
        path: path.to_owned(),
        headers: BTreeMap::new(),
        body: None,
        expect_status: 200,
        terminal_events: Vec::new(),
        expect_events: Vec::new(),
        id_ordering: SseIdOrdering::None,
        require_heartbeat: false,
        reconnect_after_frame: None,
        expect_reset_on_reconnect: false,
        payload_mode: SsePayloadMode::CanonicalJson,
    }
}

// ---------------------------------------------------------------------------
// Parser tests
// ---------------------------------------------------------------------------

#[test]
fn parser_handles_bom_mixed_endings_multiline_data_comments_retry_and_nul_id() {
    let raw = concat!(
        "\u{FEFF}",
        ": ping\r\n",
        "retry: 2500\r",
        "event: update\n",
        "id: 42\r\n",
        "data: line1\r\n",
        "data:line2\n",
        "\r\n",
        "id: bad\0id\n",
        "event: temp\n",
        "event: \n",
        "data: default-msg\r",
        "\r"
    );

    // Feed 1 byte at a time so BOM, \r\n, and \r boundaries split across chunks.
    let mut parser = SseParser::new();
    let mut frames = Vec::new();
    for b in raw.as_bytes() {
        frames.extend(parser.push_bytes(&[*b]).expect("push byte"));
    }
    frames.extend(parser.finish().expect("finish"));

    assert_eq!(frames.len(), 3);
    assert!(frames[0].is_heartbeat);
    assert_eq!(frames[0].comment.as_deref(), Some("ping"));

    assert!(!frames[1].is_heartbeat);
    assert_eq!(frames[1].event, "update");
    assert_eq!(frames[1].id.as_deref(), Some("42"));
    assert_eq!(frames[1].data, "line1\nline2");
    assert_eq!(frames[1].retry, Some(2500));

    assert!(!frames[2].is_heartbeat);
    assert_eq!(frames[2].event, "message");
    assert_eq!(frames[2].id, None);
    assert_eq!(frames[2].data, "default-msg");
    assert_eq!(parser.last_event_id(), Some("42"));
    assert_eq!(parser.last_retry_ms(), Some(2500));
}

#[test]
fn parser_enforces_line_and_frame_caps() {
    let mut line_parser = SseParser::with_limits(8, 64);
    let err = line_parser
        .push_bytes(b"data: 123456789\n\n")
        .expect_err("oversized line must fail");
    assert!(matches!(err, SseParseError::LineTooLong { max_bytes: 8 }));

    let mut frame_parser = SseParser::with_limits(64, 10);
    let err = frame_parser
        .push_bytes(b"data: 123456\ndata: 789012\n\n")
        .expect_err("oversized frame must fail");
    assert!(matches!(err, SseParseError::FrameTooLong { max_bytes: 10 }));

    // Sanity check convenience helper on valid stream.
    let ok = parse_sse_bytes(b"data: hi\n\n").expect("valid stream");
    assert_eq!(ok.len(), 1);
    assert_eq!(ok[0].data, "hi");
}

// ---------------------------------------------------------------------------
// Plan validation tests
// ---------------------------------------------------------------------------

#[test]
fn plan_defaults_and_validation_rules() {
    let plan = parse_sse_probe_plan(
        r#"
[[step]]
id = "events"
path = "/stream"
expect_events = ["tick", "done"]
terminal_events = ["done"]
id_ordering = "monotonic"
require_heartbeat = true
"#,
    )
    .expect("valid plan");

    assert_eq!(plan.stream_timeout_ms, DEFAULT_STREAM_TIMEOUT_MS);
    assert_eq!(plan.max_frames, DEFAULT_MAX_FRAMES);
    assert!(!plan.ignore_heartbeats);
    assert_eq!(plan.steps[0].method, "GET");
    assert_eq!(plan.steps[0].expect_status, DEFAULT_EXPECT_STATUS);
    assert_eq!(plan.steps[0].payload_mode, SsePayloadMode::CanonicalJson);

    let invalid_cases = [
        ("zero timeout", "stream_timeout_ms = 0\n"),
        ("zero max_frames", "max_frames = 0\n"),
        ("empty id", "[[step]]\nid = \" \"\npath = \"/s\"\n"),
        (
            "duplicate id",
            "[[step]]\nid = \"a\"\npath = \"/s\"\n[[step]]\nid = \"a\"\npath = \"/s2\"\n",
        ),
        (
            "bad method",
            "[[step]]\nid = \"a\"\nmethod = \"YEET\"\npath = \"/s\"\n",
        ),
        ("relative path", "[[step]]\nid = \"a\"\npath = \"stream\"\n"),
        (
            "scheme-relative path",
            "[[step]]\nid = \"a\"\npath = \"//evil/stream\"\n",
        ),
        (
            "empty terminal event",
            "[[step]]\nid = \"a\"\npath = \"/s\"\nterminal_events = [\"\"]\n",
        ),
        (
            "empty expect event",
            "[[step]]\nid = \"a\"\npath = \"/s\"\nexpect_events = [\" \"]\n",
        ),
        (
            "zero reconnect",
            "[[step]]\nid = \"a\"\npath = \"/s\"\nreconnect_after_frame = 0\n",
        ),
    ];

    for (label, toml_src) in invalid_cases {
        let res = parse_sse_probe_plan(toml_src);
        assert!(
            matches!(res, Err(SseProbeError::InvalidPlan(_))),
            "expected InvalidPlan for {label}, got {res:?}"
        );
    }

    assert!(matches!(
        parse_sse_probe_plan("unknown_key = true\n"),
        Err(SseProbeError::ParsePlan(_))
    ));
}

// ---------------------------------------------------------------------------
// Live mock SSE server differential tests
// ---------------------------------------------------------------------------

#[test]
fn matching_stream_with_heartbeat_and_terminal_passes_and_reconciles() {
    let body = concat!(
        ": ping\n\n",
        "event: tick\nid: 1\ndata: {\"n\":1,\"ok\":true}\n\n",
        "event: done\nid: 2\ndata: {\"ok\":true,\"n\":2}\n\n"
    );
    let (orig_url, orig_h) =
        spawn_sse_server(1, move |_, _, s| write_sse_response(s, "200 OK", body));
    let port_body = concat!(
        ": ping\n\n",
        "event: tick\nid: 1\ndata: {\"ok\":true,\"n\":1}\n\n",
        "event: done\nid: 2\ndata: {\"n\":2,\"ok\":true}\n\n"
    );
    let (port_url, port_h) =
        spawn_sse_server(1, move |_, _, s| write_sse_response(s, "200 OK", port_body));

    let mut step = default_step("live-match", "/events");
    step.expect_events = vec!["tick".to_owned(), "done".to_owned()];
    step.terminal_events = vec!["done".to_owned()];
    step.id_ordering = SseIdOrdering::Monotonic;
    step.require_heartbeat = true;
    step.payload_mode = SsePayloadMode::CanonicalJson;

    let plan = base_plan(step.clone());
    let opts = SseClientOptions::default();

    let orig = execute_sse_step(&orig_url, &plan, &step, &opts).expect("orig capture");
    let port = execute_sse_step(&port_url, &plan, &step, &opts).expect("port capture");
    orig_h.join().expect("orig join");
    port_h.join().expect("port join");

    assert_eq!(orig.stop_reason, SseStopReason::TerminalEvent);
    assert_eq!(port.stop_reason, SseStopReason::TerminalEvent);
    let diff = compare_sse_streams(&step, &orig, &port, false);
    assert!(diff.passed, "unexpected violations: {diff:?}");

    // Monotone cited -> observed:1 -> observed:2
    let r1 = reconcile_sse_step(Evidence::Cited, &diff);
    assert!(r1.confirmed && !r1.requeue);
    assert_eq!(r1.previous_label, "cited");
    assert_eq!(r1.next_label, "observed:1");
    assert_eq!(r1.next, Evidence::Observed(1));

    let r2 = reconcile_sse_step(r1.next, &diff);
    assert!(r2.confirmed && !r2.requeue);
    assert_eq!(r2.previous_label, "observed:1");
    assert_eq!(r2.next_label, "observed:2");
    assert_eq!(r2.next, Evidence::Observed(2));
}

#[test]
fn dropped_event_name_fails_and_does_not_upgrade_evidence() {
    let orig_body =
        "event: start\nid: 1\ndata: {\"a\":1}\n\nevent: done\nid: 2\ndata: {\"a\":2}\n\n";
    let port_body = "event: done\nid: 2\ndata: {\"a\":2}\n\n";
    let (orig_url, orig_h) =
        spawn_sse_server(1, move |_, _, s| write_sse_response(s, "200 OK", orig_body));
    let (port_url, port_h) =
        spawn_sse_server(1, move |_, _, s| write_sse_response(s, "200 OK", port_body));

    let mut step = default_step("drop-ev", "/events");
    step.expect_events = vec!["start".to_owned(), "done".to_owned()];
    step.terminal_events = vec!["done".to_owned()];
    let plan = base_plan(step.clone());
    let opts = SseClientOptions::default();

    let orig = execute_sse_step(&orig_url, &plan, &step, &opts).expect("orig");
    let port = execute_sse_step(&port_url, &plan, &step, &opts).expect("port");
    orig_h.join().expect("orig join");
    port_h.join().expect("port join");

    let diff = compare_sse_streams(&step, &orig, &port, false);
    assert!(!diff.passed);
    assert!(
        diff.port_violations
            .iter()
            .any(|v| v.kind == SseViolationKind::MissingExpectedEvent)
    );
    assert!(
        diff.diff_violations
            .iter()
            .any(|v| v.kind == SseViolationKind::FrameCountMismatch)
    );

    let rec = reconcile_sse_step(Evidence::Cited, &diff);
    assert!(!rec.confirmed && rec.requeue);
    assert_eq!(rec.previous, Evidence::Cited);
    assert_eq!(rec.next, Evidence::Cited);
    assert_eq!(rec.next_label, "cited");
}

#[test]
fn canonical_json_key_order_passes_while_value_drift_and_exact_mode_fail() {
    let orig_body = "data: {\"a\":1,\"nested\":{\"x\":2,\"y\":3}}\n\n";
    let same_reordered = "data: {\"nested\":{\"y\":3,\"x\":2},\"a\":1}\n\n";
    let drifted_body = "data: {\"a\":99,\"nested\":{\"y\":3,\"x\":2}}\n\n";

    let (orig_url, orig_h) =
        spawn_sse_server(2, move |_, _, s| write_sse_response(s, "200 OK", orig_body));
    let (port_ok_url, port_ok_h) = spawn_sse_server(1, move |_, _, s| {
        write_sse_response(s, "200 OK", same_reordered)
    });
    let (port_drift_url, port_drift_h) = spawn_sse_server(1, move |_, _, s| {
        write_sse_response(s, "200 OK", drifted_body)
    });

    let step = default_step("json-cmp", "/events");
    let plan = base_plan(step.clone());
    let opts = SseClientOptions::default();

    let orig1 = execute_sse_step(&orig_url, &plan, &step, &opts).expect("orig1");
    let port_ok = execute_sse_step(&port_ok_url, &plan, &step, &opts).expect("port_ok");
    let orig2 = execute_sse_step(&orig_url, &plan, &step, &opts).expect("orig2");
    let port_drift = execute_sse_step(&port_drift_url, &plan, &step, &opts).expect("port_drift");
    orig_h.join().expect("orig join");
    port_ok_h.join().expect("port ok join");
    port_drift_h.join().expect("port drift join");

    let pass = compare_sse_streams(&step, &orig1, &port_ok, false);
    assert!(
        pass.passed,
        "canonical JSON key order should pass: {pass:?}"
    );

    let mut exact_step = step.clone();
    exact_step.payload_mode = SsePayloadMode::Exact;
    let exact_fail = compare_sse_streams(&exact_step, &orig1, &port_ok, false);
    assert!(!exact_fail.passed);
    assert!(
        exact_fail
            .diff_violations
            .iter()
            .any(|v| v.kind == SseViolationKind::FramePayloadMismatch)
    );

    let drift = compare_sse_streams(&step, &orig2, &port_drift, false);
    assert!(!drift.passed);
    assert!(
        drift
            .diff_violations
            .iter()
            .any(|v| v.kind == SseViolationKind::FramePayloadMismatch)
    );
}

#[test]
fn heartbeat_toggle_controls_comment_diff() {
    let orig_body = ": ping\n\ndata: {\"k\":1}\n\n";
    let port_body = ": keepalive\n\ndata: {\"k\":1}\n\n";
    let (orig_url, orig_h) =
        spawn_sse_server(1, move |_, _, s| write_sse_response(s, "200 OK", orig_body));
    let (port_url, port_h) =
        spawn_sse_server(1, move |_, _, s| write_sse_response(s, "200 OK", port_body));

    let step = default_step("hb", "/events");
    let plan = base_plan(step.clone());
    let opts = SseClientOptions::default();

    let orig = execute_sse_step(&orig_url, &plan, &step, &opts).expect("orig");
    let port = execute_sse_step(&port_url, &plan, &step, &opts).expect("port");
    orig_h.join().expect("orig join");
    port_h.join().expect("port join");

    let strict = compare_sse_streams(&step, &orig, &port, false);
    assert!(!strict.passed);
    assert!(
        strict
            .diff_violations
            .iter()
            .any(|v| v.kind == SseViolationKind::HeartbeatMismatch)
    );

    let ignored = compare_sse_streams(&step, &orig, &port, true);
    assert!(
        ignored.passed,
        "ignoring heartbeats should pass: {ignored:?}"
    );
}

#[test]
fn non_monotonic_id_fails_while_numeric_increase_passes() {
    let bad_body = "id: 10\ndata: {\"v\":1}\n\nid: 2\ndata: {\"v\":2}\n\n";
    let good_body = "id: 2\ndata: {\"v\":1}\n\nid: 10\ndata: {\"v\":2}\n\n";
    let (bad_url, bad_h) =
        spawn_sse_server(1, move |_, _, s| write_sse_response(s, "200 OK", bad_body));
    let (good_url, good_h) =
        spawn_sse_server(1, move |_, _, s| write_sse_response(s, "200 OK", good_body));

    let mut step = default_step("mono", "/events");
    step.id_ordering = SseIdOrdering::Monotonic;
    let plan = base_plan(step.clone());
    let opts = SseClientOptions::default();

    let bad = execute_sse_step(&bad_url, &plan, &step, &opts).expect("bad");
    let good = execute_sse_step(&good_url, &plan, &step, &opts).expect("good");
    bad_h.join().expect("bad join");
    good_h.join().expect("good join");

    let bad_val = validate_captured_stream(&step, &bad);
    assert!(!bad_val.passed);
    assert!(
        bad_val
            .violations
            .iter()
            .any(|v| v.kind == SseViolationKind::NonMonotonicId)
    );

    let good_val = validate_captured_stream(&step, &good);
    assert!(good_val.passed, "2 -> 10 must be monotonic: {good_val:?}");

    // High-water mark: 10 -> 5 -> 6 must flag both 5 and 6 against 10.
    let dip_body =
        "id: 10\ndata: {\"v\":1}\n\nid: 5\ndata: {\"v\":2}\n\nid: 6\ndata: {\"v\":3}\n\n";
    let (dip_url, dip_h) =
        spawn_sse_server(1, move |_, _, s| write_sse_response(s, "200 OK", dip_body));
    let dip = execute_sse_step(&dip_url, &plan, &step, &opts).expect("dip");
    dip_h.join().expect("dip join");
    let dip_val = validate_captured_stream(&step, &dip);
    let mono_count = dip_val
        .violations
        .iter()
        .filter(|v| v.kind == SseViolationKind::NonMonotonicId)
        .count();
    assert_eq!(
        mono_count, 2,
        "10 -> 5 -> 6 must keep high-water mark 10 and flag both 5 and 6: {dip_val:?}"
    );
}

#[test]
fn reconnect_decrease_before_reset_fails_cross_phase_monotonicity() {
    let (url, handle) = spawn_sse_server(2, move |idx, _, s| {
        if idx == 0 {
            write_sse_response(s, "200 OK", "event: tick\nid: 10\ndata: {\"n\":10}\n\n");
        } else {
            write_sse_response(
                s,
                "200 OK",
                "event: tick\nid: 1\ndata: {\"n\":1}\n\nevent: reset\ndata: {\"ok\":true}\n\n",
            );
        }
    });

    let mut step = default_step("late-reset", "/events");
    step.id_ordering = SseIdOrdering::Monotonic;
    step.reconnect_after_frame = Some(1);
    step.expect_reset_on_reconnect = true;
    let plan = base_plan(step.clone());

    let captured =
        execute_sse_step(&url, &plan, &step, &SseClientOptions::default()).expect("capture");
    handle.join().expect("join");

    let val = validate_captured_stream(&step, &captured);
    assert!(!val.passed);
    assert!(
        val.violations
            .iter()
            .any(|v| v.kind == SseViolationKind::NonMonotonicId && v.phase == "reconnect"),
        "expected reconnect NonMonotonicId before reset: {val:?}"
    );
}

#[test]
fn max_frames_stops_slow_stream_immediately_without_timeout() {
    let (url, handle) = spawn_sse_server(1, move |_, _, s| {
        let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
        if s.write_all(headers.as_bytes()).is_err() {
            return;
        }
        for i in 1..=2 {
            let chunk = format!("event: tick\nid: {i}\ndata: {{\"i\":{i}}}\n\n");
            if s.write_all(chunk.as_bytes()).is_err() || s.flush().is_err() {
                return;
            }
        }
        // Hold connection open well beyond what a fast MaxFrames stop should take.
        thread::sleep(Duration::from_secs(2));
    });

    let step = default_step("max-frames-now", "/events");
    let mut plan = base_plan(step.clone());
    plan.stream_timeout_ms = 5_000;
    plan.max_frames = 2;

    let start = Instant::now();
    let captured =
        execute_sse_step(&url, &plan, &step, &SseClientOptions::default()).expect("capture");
    let elapsed = start.elapsed();

    assert_eq!(captured.stop_reason, SseStopReason::MaxFrames);
    assert_eq!(captured.frames.len(), 2);
    assert!(
        elapsed < Duration::from_secs(1),
        "max_frames waited for next chunk/timeout: {elapsed:?}"
    );
    handle.join().expect("join");
}

#[test]
fn trailing_frame_after_terminal_fails() {
    let body = concat!(
        "event: tick\nid: 1\ndata: {\"ok\":true}\n\n",
        "event: done\nid: 2\ndata: {\"ok\":true}\n\n",
        "event: extra\nid: 3\ndata: {\"oops\":true}\n\n"
    );
    let (url, handle) = spawn_sse_server(1, move |_, _, s| write_sse_response(s, "200 OK", body));

    let mut step = default_step("trailing", "/events");
    step.terminal_events = vec!["done".to_owned()];
    let plan = base_plan(step.clone());

    let captured =
        execute_sse_step(&url, &plan, &step, &SseClientOptions::default()).expect("capture");
    handle.join().expect("join");

    let validation = validate_captured_stream(&step, &captured);
    assert!(!validation.passed);
    assert!(
        validation
            .violations
            .iter()
            .any(|v| v.kind == SseViolationKind::TrailingFrameAfterTerminal)
    );
}

#[test]
fn two_phase_last_event_id_reconnect_pass_reset_and_broken_reconnect_fail() {
    let seen_headers = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let seen_ref = Arc::clone(&seen_headers);
    let (ok_url, ok_h) = spawn_sse_server(2, move |idx, req, s| {
        seen_ref.lock().unwrap().push(req.last_event_id.clone());
        if idx == 0 {
            write_sse_response(
                s,
                "200 OK",
                "event: tick\nid: 1\ndata: {\"n\":1}\n\nevent: tick\nid: 2\ndata: {\"n\":2}\n\n",
            );
        } else {
            assert_eq!(req.last_event_id.as_deref(), Some("2"));
            write_sse_response(
                s,
                "200 OK",
                "event: tick\nid: 3\ndata: {\"n\":3}\n\nevent: done\nid: 4\ndata: {\"n\":4}\n\n",
            );
        }
    });

    let mut step = default_step("reconnect-ok", "/events");
    step.id_ordering = SseIdOrdering::Monotonic;
    step.terminal_events = vec!["done".to_owned()];
    step.reconnect_after_frame = Some(2);
    let plan = base_plan(step.clone());
    let opts = SseClientOptions::default();

    let captured = execute_sse_step(&ok_url, &plan, &step, &opts).expect("reconnect ok");
    ok_h.join().expect("ok join");
    assert_eq!(captured.stop_reason, SseStopReason::ReconnectPoint);
    let rec = captured.reconnect.as_ref().expect("reconnect capture");
    assert_eq!(rec.sent_last_event_id.as_deref(), Some("2"));
    assert_eq!(rec.frames.len(), 2);
    assert!(validate_captured_stream(&step, &captured).passed);
    assert_eq!(
        *seen_headers.lock().unwrap(),
        vec![None, Some("2".to_owned())]
    );

    // Reset event on reconnect restarts monotonic IDs cleanly.
    let (reset_url, reset_h) = spawn_sse_server(2, move |idx, _, s| {
        if idx == 0 {
            write_sse_response(
                s,
                "200 OK",
                "event: tick\nid: 10\ndata: {\"n\":10}\n\nevent: tick\nid: 11\ndata: {\"n\":11}\n\n",
            );
        } else {
            write_sse_response(
                s,
                "200 OK",
                "event: reset\ndata: {\"reason\":\"expired\"}\n\nevent: tick\nid: 1\ndata: {\"n\":1}\n\n",
            );
        }
    });
    let mut reset_step = step.clone();
    reset_step.expect_reset_on_reconnect = true;
    let reset_cap = execute_sse_step(&reset_url, &plan, &reset_step, &opts).expect("reset cap");
    reset_h.join().expect("reset join");
    assert!(
        validate_captured_stream(&reset_step, &reset_cap).passed,
        "reset event should allow ID restart"
    );

    // Broken reconnect: server returns 500 and omits expected reset event.
    let (bad_url, bad_h) = spawn_sse_server(2, move |idx, _, s| {
        if idx == 0 {
            write_sse_response(
                s,
                "200 OK",
                "event: tick\nid: 5\ndata: {\"n\":5}\n\nevent: tick\nid: 6\ndata: {\"n\":6}\n\n",
            );
        } else {
            write_sse_response(s, "500 Internal Server Error", "");
        }
    });
    let bad_cap = execute_sse_step(&bad_url, &plan, &reset_step, &opts).expect("bad cap");
    bad_h.join().expect("bad join");
    let bad_val = validate_captured_stream(&reset_step, &bad_cap);
    assert!(!bad_val.passed);
    assert!(
        bad_val
            .violations
            .iter()
            .any(|v| v.kind == SseViolationKind::UnexpectedStatus)
    );
    assert!(
        bad_val
            .violations
            .iter()
            .any(|v| v.kind == SseViolationKind::MissingResetOnReconnect)
    );

    // Broken reconnect capture missing Last-Event-ID header.
    let tampered = CapturedSseStream {
        reconnect: Some(SseReconnectCapture {
            sent_last_event_id: None,
            status: 200,
            frames: Vec::new(),
            stop_reason: SseStopReason::Eof,
        }),
        ..captured
    };
    let tampered_val = validate_captured_stream(&step, &tampered);
    assert!(!tampered_val.passed);
    assert!(
        tampered_val
            .violations
            .iter()
            .any(|v| v.kind == SseViolationKind::MissingLastEventIdHeader)
    );
}

#[test]
fn timeout_cap_stops_infinite_stream_cleanly() {
    let (url, handle) = spawn_sse_server(1, move |_, _, s| {
        let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
        if s.write_all(headers.as_bytes()).is_err() {
            return;
        }
        for i in 0..200 {
            let chunk = format!("event: tick\nid: {i}\ndata: {{\"i\":{i}}}\n\n");
            if s.write_all(chunk.as_bytes()).is_err() || s.flush().is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
    });

    let step = default_step("infinite", "/events");
    let mut plan = base_plan(step.clone());
    plan.stream_timeout_ms = 200;
    plan.max_frames = 500;

    let start = Instant::now();
    let captured = execute_sse_step(&url, &plan, &step, &SseClientOptions::default())
        .expect("timeout capture");
    let elapsed = start.elapsed();

    assert_eq!(captured.stop_reason, SseStopReason::Timeout);
    assert!(
        !captured.frames.is_empty(),
        "should capture frames before timeout"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "infinite stream did not stop promptly: {elapsed:?}"
    );
    handle.join().expect("server thread exit");
}

#[test]
fn remote_url_without_dual_flags_refused_by_fence() {
    let step = default_step("remote", "/events");
    let plan = base_plan(step.clone());

    for policy in [
        BaseUrlPolicy::new(false, false),
        BaseUrlPolicy::new(true, false),
        BaseUrlPolicy::new(false, true),
    ] {
        let opts = SseClientOptions {
            policy,
            ..SseClientOptions::default()
        };
        let err = execute_sse_step("https://example.com", &plan, &step, &opts)
            .expect_err("remote URL must be refused without dual flags");
        assert!(
            matches!(err, SseProbeError::FenceRefused { .. }),
            "expected FenceRefused for {policy:?}, got {err:?}"
        );
    }
}
