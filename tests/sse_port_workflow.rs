//! End-to-end real-binary tests for `nasca port compare-sse` against live
//! `127.0.0.1:0` mock SSE servers (issue #222).

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::Arc;
use std::thread;

use serde_json::{Value, json};

fn nasca_bin() -> &'static str {
    env!("CARGO_BIN_EXE_nasca")
}

fn scratch_dir(label: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("scratch")
        .join("tmp")
        .join("sse-port-workflow")
        .join(format!("{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create scratch test dir");
    dir
}

fn run_nasca(args: &[&str]) -> Output {
    Command::new(nasca_bin())
        .args(args)
        .output()
        .expect("spawn nasca")
}

fn parse_json_stdout(output: &Output) -> Value {
    let text = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&text)
        .unwrap_or_else(|err| panic!("expected JSON stdout, got {err}:\nstdout: {text}"))
}

fn spawn_sse_server(
    max_requests: usize,
    handler: impl Fn(Option<String>) -> String + Send + Sync + 'static,
) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock sse server");
    let addr = listener.local_addr().expect("local addr");
    let handler = Arc::new(handler);
    let handle = thread::spawn(move || {
        for _ in 0..max_requests {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
            let mut last_event_id = None;
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            break;
                        }
                        if let Some((k, v)) = trimmed.split_once(':')
                            && k.trim().eq_ignore_ascii_case("last-event-id")
                        {
                            last_event_id = Some(v.trim().to_owned());
                        }
                    }
                }
            }
            let body = handler(last_event_id);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    (format!("http://{addr}"), handle)
}

#[test]
fn compare_sse_matching_stream_with_heartbeat_and_reconnect_passes() {
    let dir = scratch_dir("match-reconnect");
    let body_fn = |last_id: Option<String>| {
        if last_id.is_some() {
            "id: 3\nevent: done\ndata: {\"ok\":true,\"b\":2,\"a\":1}\n\n".to_owned()
        } else {
            ": ping\n\nid: 1\nevent: progress\ndata: {\"b\":1,\"a\":10}\n\nid: 2\nevent: done\ndata: {\"ok\":true}\n\n".to_owned()
        }
    };
    let port_body_fn = |last_id: Option<String>| {
        if last_id.is_some() {
            "id: 3\nevent: done\ndata: {\"a\":1,\"b\":2,\"ok\":true}\n\n".to_owned()
        } else {
            ": ping\n\nid: 1\nevent: progress\ndata: {\"a\":10,\"b\":1}\n\nid: 2\nevent: done\ndata: {\"ok\":true}\n\n".to_owned()
        }
    };
    let (orig_url, orig_handle) = spawn_sse_server(2, body_fn);
    let (port_url, port_handle) = spawn_sse_server(2, port_body_fn);

    let plan = dir.join("plan.toml");
    fs::write(
        &plan,
        r#"
stream_timeout_ms = 5000
max_frames = 10

[[step]]
id = "events_stream"
method = "GET"
path = "/events"
expect_status = 200
expect_events = ["progress", "done"]
terminal_events = ["done"]
id_ordering = "monotonic"
payload_mode = "canonical_json"
require_heartbeat = true
reconnect_after_frame = 1
"#,
    )
    .expect("write plan");

    let ev_path = dir.join("evidence.json");
    fs::write(
        &ev_path,
        serde_json::to_string_pretty(&json!({
            "schema_version": "1.0",
            "evidence": [{ "step_id": "events_stream", "grade": "cited" }]
        }))
        .expect("json"),
    )
    .expect("write evidence");
    let out_path = dir.join("updated-evidence.json");

    let output = run_nasca(&[
        "--json",
        "port",
        "compare-sse",
        "--plan",
        plan.to_str().expect("utf8"),
        "--original",
        &orig_url,
        "--ported",
        &port_url,
        "--evidence",
        ev_path.to_str().expect("utf8"),
        "--out",
        out_path.to_str().expect("utf8"),
    ]);

    orig_handle.join().expect("orig server thread");
    port_handle.join().expect("port server thread");

    assert!(
        output.status.success(),
        "expected exit 0, got {:?}:\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let payload = parse_json_stdout(&output);
    assert_eq!(payload["report"]["all_passed"], true);
    assert_eq!(payload["report"]["passed_steps"], 1);
    assert_eq!(payload["reconciled"][0]["confirmed"], true);
    assert_eq!(payload["reconciled"][0]["next"], "observed:1");
    assert_eq!(payload["reconciled"][0]["requeue"], false);
    assert!(out_path.is_file());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn compare_sse_detects_dropped_event_and_payload_drift() {
    let dir = scratch_dir("drift");
    let (orig_url, orig_handle) = spawn_sse_server(1, |_| {
        "id: 1\nevent: progress\ndata: {\"pct\":50}\n\nid: 2\nevent: done\ndata: {\"ok\":true}\n\n"
            .to_owned()
    });
    let (port_url, port_handle) = spawn_sse_server(1, |_| {
        "id: 1\nevent: progress\ndata: {\"pct\":99}\n\n".to_owned()
    });

    let plan = dir.join("plan.toml");
    fs::write(
        &plan,
        r#"
stream_timeout_ms = 5000
max_frames = 10

[[step]]
id = "events_stream"
method = "GET"
path = "/events"
expect_status = 200
expect_events = ["progress", "done"]
terminal_events = ["done"]
id_ordering = "monotonic"
payload_mode = "canonical_json"
"#,
    )
    .expect("write plan");

    let ev_path = dir.join("evidence.json");
    fs::write(
        &ev_path,
        serde_json::to_string_pretty(&json!({
            "schema_version": "1.0",
            "evidence": [{ "step_id": "events_stream", "grade": "cited" }]
        }))
        .expect("json"),
    )
    .expect("write evidence");

    let output = run_nasca(&[
        "--json",
        "port",
        "compare-sse",
        "--plan",
        plan.to_str().expect("utf8"),
        "--original",
        &orig_url,
        "--ported",
        &port_url,
        "--evidence",
        ev_path.to_str().expect("utf8"),
    ]);

    orig_handle.join().expect("orig server thread");
    port_handle.join().expect("port server thread");

    assert_eq!(output.status.code(), Some(1));
    let payload = parse_json_stdout(&output);
    assert_eq!(payload["report"]["all_passed"], false);
    assert_eq!(payload["reconciled"][0]["confirmed"], false);
    assert_eq!(payload["reconciled"][0]["next"], "cited");
    assert_eq!(payload["reconciled"][0]["requeue"], true);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn compare_sse_refuses_remote_url_without_dual_flags() {
    let dir = scratch_dir("remote-fence");
    let plan = dir.join("plan.toml");
    fs::write(
        &plan,
        r#"
stream_timeout_ms = 1000
max_frames = 5

[[step]]
id = "remote"
method = "GET"
path = "/events"
"#,
    )
    .expect("write plan");

    let output = run_nasca(&[
        "--json",
        "port",
        "compare-sse",
        "--plan",
        plan.to_str().expect("utf8"),
        "--original",
        "https://example.com",
        "--ported",
        "http://127.0.0.1:9999",
    ]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("fence_refused"),
        "expected fence_refused, got stderr: {stderr}"
    );

    let output_one_flag = run_nasca(&[
        "--json",
        "port",
        "compare-sse",
        "--plan",
        plan.to_str().expect("utf8"),
        "--original",
        "https://example.com",
        "--ported",
        "http://127.0.0.1:9999",
        "--allow-remote",
    ]);
    assert_eq!(output_one_flag.status.code(), Some(1));
    let stderr2 = String::from_utf8_lossy(&output_one_flag.stderr);
    assert!(
        stderr2.contains("fence_refused"),
        "expected fence_refused with only --allow-remote, got stderr: {stderr2}"
    );

    // Malformed URL must return exit 2 with `invalid_url`, not `fence_refused`.
    let output_bad_url = run_nasca(&[
        "--json",
        "port",
        "compare-sse",
        "--plan",
        plan.to_str().expect("utf8"),
        "--original",
        "not-a-url",
        "--ported",
        "http://127.0.0.1:9999",
    ]);
    assert_eq!(output_bad_url.status.code(), Some(2));
    let stderr3 = String::from_utf8_lossy(&output_bad_url.stderr);
    assert!(
        stderr3.contains("invalid_url"),
        "expected invalid_url for malformed URL, got stderr: {stderr3}"
    );
    let _ = fs::remove_dir_all(&dir);
}
