//! End-to-end stdio protocol test for `nasca mcp --repo PATH`.
//!
//! Spawns the real binary with `CARGO_BIN_EXE_nasca` and speaks rmcp's stdio
//! framing: newline-delimited JSON-RPC 2.0, one JSON object per line, no
//! `Content-Length` headers. Every read is time-bounded and the child is
//! killed on failure so the test cannot hang.

use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);
const EXIT_TIMEOUT: Duration = Duration::from_secs(5);

const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.8"
serde = { version = "1", features = ["derive"] }
"#;

const AXUM_SOURCE: &str = r#"use axum::{Router, routing::get, Json};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
    pub seed: u64,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(get_runs))
}

async fn get_runs() -> Json<RunSummary> {
    let summary = RunSummary { id: "run".to_owned(), seed: 7 };
    Json(summary)
}
"#;

fn write_repo(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempdir().expect("tempdir");
    for (rel, content) in files {
        let path = dir.path().join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, content).expect("write fixture");
    }
    let root = dir.path().to_path_buf();
    (dir, root)
}

fn axum_repo() -> (tempfile::TempDir, PathBuf) {
    write_repo(&[("Cargo.toml", AXUM_CARGO), ("src/server.rs", AXUM_SOURCE)])
}

struct McpChild {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<String>,
    stdout_reader: Option<JoinHandle<()>>,
    stderr_reader: Option<JoinHandle<()>>,
    stderr: Arc<Mutex<String>>,
    finished: bool,
}

impl McpChild {
    fn spawn(repo: &Path) -> Self {
        Self::spawn_with(repo, &[], &[])
    }

    /// Spawn `nasca mcp --repo REPO EXTRA_ARGS...` with extra environment.
    fn spawn_with(repo: &Path, extra_args: &[&OsStr], envs: &[(&str, &OsStr)]) -> Self {
        Self::spawn_in(repo, None, extra_args, envs)
    }

    /// [`McpChild::spawn_with`] with an optional working directory.
    fn spawn_in(
        repo: &Path,
        cwd: Option<&Path>,
        extra_args: &[&OsStr],
        envs: &[(&str, &OsStr)],
    ) -> Self {
        let mut command = Command::new(BIN);
        command.arg("mcp").arg("--repo").arg(repo).args(extra_args);
        command.env_remove("NASCA_VIMANAM_BIN");
        // Stop git discovery at the system temp dir, so `nasca_init` on a
        // temp-dir fixture never writes to a repository enclosing $TMPDIR
        // (Nasca keeps GIT_CEILING_DIRECTORIES). `envs` may override it.
        let temp = std::env::temp_dir();
        command.env(
            "GIT_CEILING_DIRECTORIES",
            std::fs::canonicalize(&temp).unwrap_or(temp),
        );
        for (key, value) in envs {
            command.env(key, value);
        }
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn nasca mcp");
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");

        let (tx, rx) = mpsc::channel::<String>();
        let stdout_reader = thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(line) => {
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        let stderr_buf = Arc::new(Mutex::new(String::new()));
        let stderr_for_reader = Arc::clone(&stderr_buf);
        let stderr_reader = thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut collected = String::new();
            let _ = reader.read_to_string(&mut collected);
            if let Ok(mut guard) = stderr_for_reader.lock() {
                guard.push_str(&collected);
            }
        });

        Self {
            child,
            stdin: Some(stdin),
            rx,
            stdout_reader: Some(stdout_reader),
            stderr_reader: Some(stderr_reader),
            stderr: stderr_buf,
            finished: false,
        }
    }

    fn stderr_text(&self) -> String {
        self.stderr
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().expect("stdin still open");
        let line = serde_json::to_string(message).expect("serialize request");
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.write_all(b"\n"))
            .and_then(|()| stdin.flush())
            .unwrap_or_else(|err| {
                panic!(
                    "failed to write {line:?} to server stdin: {err}; stderr: {}",
                    self.stderr_text()
                )
            });
    }

    fn recv_frame(&mut self) -> Value {
        let line = self
            .rx
            .recv_timeout(RESPONSE_TIMEOUT)
            .unwrap_or_else(|err| {
                panic!(
                    "timed out or stdout closed waiting for protocol frame: {err}; stderr: {}",
                    self.stderr_text()
                )
            });
        let frame: Value = serde_json::from_str(&line).unwrap_or_else(|err| {
            panic!("stdout line is not a JSON protocol frame ({err}): {line:?}")
        });
        assert_eq!(
            frame["jsonrpc"], "2.0",
            "protocol frame must be JSON-RPC 2.0: {frame}"
        );
        assert!(
            frame.get("id").is_some()
                || frame.get("result").is_some()
                || frame.get("error").is_some()
                || frame.get("method").is_some(),
            "unexpected JSON-RPC frame shape: {frame}"
        );
        frame
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }));
        for _ in 0..8 {
            let frame = self.recv_frame();
            if frame.get("id") == Some(&json!(id)) {
                return frame;
            }
            assert!(
                frame.get("method").is_some(),
                "unexpected response frame while waiting for id {id}: {frame}"
            );
        }
        panic!("too many protocol frames before response id {id}");
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }));
    }

    fn call_tool(&mut self, id: u64, name: &str, arguments: Value) -> Value {
        let frame = self.request(
            id,
            "tools/call",
            json!({
                "name": name,
                "arguments": arguments,
            }),
        );
        assert!(
            frame.get("error").is_none(),
            "tools/call {name} returned protocol error: {frame}"
        );
        frame["result"].clone()
    }

    fn finish(mut self) {
        // Close stdin: the server must see EOF, flush any pending responses,
        // and exit cleanly.
        drop(self.stdin.take());
        let deadline = Instant::now() + EXIT_TIMEOUT;
        loop {
            match self.child.try_wait().expect("poll child") {
                Some(status) => {
                    self.finished = true;
                    assert!(
                        status.success(),
                        "nasca mcp exited with {status}; stderr: {}",
                        self.stderr_text()
                    );
                    break;
                }
                None if Instant::now() >= deadline => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    self.finished = true;
                    panic!(
                        "nasca mcp did not exit within {EXIT_TIMEOUT:?} after stdin close; stderr: {}",
                        self.stderr_text()
                    );
                }
                None => thread::sleep(Duration::from_millis(20)),
            }
        }
        if let Some(handle) = self.stdout_reader.take() {
            handle.join().expect("join stdout reader");
        }
        if let Some(handle) = self.stderr_reader.take() {
            handle.join().expect("join stderr reader");
        }
        let leftover: Vec<String> = self.rx.try_iter().collect();
        assert!(
            leftover.is_empty(),
            "unexpected extra stdout frames after shutdown: {leftover:?}"
        );
    }
}

impl Drop for McpChild {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn assert_success_tool_result(result: &Value) -> Value {
    assert_eq!(result["isError"], json!(false), "tool result: {result}");
    let structured = result
        .get("structuredContent")
        .cloned()
        .unwrap_or_else(|| panic!("missing structuredContent in tool result: {result}"));
    let text = result["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("missing text content in tool result: {result}"));
    let parsed: Value = serde_json::from_str(text)
        .unwrap_or_else(|err| panic!("tool text is not JSON ({err}): {text:?}"));
    assert_eq!(parsed, structured);
    structured
}

fn assert_error_tool_result(result: &Value, expected_code: &str) -> Value {
    assert_eq!(result["isError"], json!(true), "tool result: {result}");
    let structured = result
        .get("structuredContent")
        .cloned()
        .unwrap_or_else(|| panic!("missing structuredContent in error result: {result}"));
    assert_eq!(
        structured["error"]["code"], expected_code,
        "error result: {structured}"
    );
    assert!(
        structured["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "error message missing: {structured}"
    );
    let text = result["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("missing error text content: {result}"));
    let parsed: Value = serde_json::from_str(text).expect("error text is JSON");
    assert_eq!(parsed, structured);
    structured
}

struct LocalMcpProbeServer {
    base_url: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<JoinHandle<()>>,
    hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl LocalMcpProbeServer {
    fn start(body: &str) -> Self {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::thread;
        use std::time::Duration;

        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind local server");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let stop = Arc::new(AtomicBool::new(false));
        let hits = Arc::new(AtomicUsize::new(0));
        let stop_thread = Arc::clone(&stop);
        let hits_thread = Arc::clone(&hits);
        let body = body.to_owned();
        let handle = thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                        let mut buffer = Vec::new();
                        let mut chunk = [0u8; 1024];
                        loop {
                            match stream.read(&mut chunk) {
                                Ok(0) => break,
                                Ok(read) => {
                                    buffer.extend_from_slice(&chunk[..read]);
                                    if buffer.windows(4).any(|w| w == b"\r\n\r\n")
                                        || buffer.len() > 16 * 1024
                                    {
                                        break;
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                        hits_thread.fetch_add(1, Ordering::SeqCst);
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            stop,
            handle: Some(handle),
            hits,
        }
    }

    fn finish(mut self) -> usize {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        self.hits.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Drop for LocalMcpProbeServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn stdio_server_initializes_lists_tools_and_serves_app_payloads() {
    let (_dir, repo) = axum_repo();
    // The server-configured vimanam binary is missing, so nasca_check degrades.
    let missing_vimanam = repo.join("missing-vimanam");
    let mut server = McpChild::spawn_with(
        &repo,
        &[OsStr::new("--vimanam-bin"), missing_vimanam.as_os_str()],
        &[],
    );

    let init = server.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "nasca-stdio-test", "version": "0.1.0" },
        }),
    );
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    assert_eq!(init["result"]["serverInfo"]["name"], "nasca");
    assert_eq!(
        init["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert!(init["result"]["capabilities"]["prompts"].is_object());

    server.notify("notifications/initialized", json!({}));

    let listed = server.request(2, "tools/list", json!({}));
    assert!(listed.get("error").is_none(), "tools/list failed: {listed}");
    let mut names: Vec<String> = listed["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name").to_owned())
        .collect();
    names.sort();
    let mut expected = vec![
        "nasca_assemble",
        "nasca_check",
        "nasca_discover",
        "nasca_init",
        "nasca_next",
        "nasca_probe",
        "nasca_register_route",
        "nasca_report",
        "nasca_submit",
    ];
    expected.sort_unstable();
    assert_eq!(names, expected);

    // Every tool exposes an object input schema.
    for tool in listed["result"]["tools"].as_array().expect("tools") {
        assert_eq!(
            tool["inputSchema"]["type"], "object",
            "tool schema not object: {tool}"
        );
    }

    // Before init, workspace tools return a structured tool error, not a crash.
    let before_init = server.call_tool(3, "nasca_report", json!({}));
    let before_error = assert_error_tool_result(&before_init, "workspace_not_initialized");
    assert!(
        before_error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("nasca_init"))
    );

    let init_result = server.call_tool(4, "nasca_init", json!({}));
    let init_payload = assert_success_tool_result(&init_result);
    assert_eq!(
        init_payload["repo_root"],
        json!(fs::canonicalize(&repo).expect("canonicalize"))
    );
    assert!(
        init_payload["adapters"]
            .as_array()
            .expect("adapters array")
            .iter()
            .any(|adapter| adapter == "rust-axum"),
        "unexpected adapters: {init_payload}"
    );
    assert!(repo.join(".nasca/state.db").is_file());

    let discover_result = server.call_tool(5, "nasca_discover", json!({}));
    let discover_payload = assert_success_tool_result(&discover_result);
    assert_eq!(discover_payload["schemas_enqueued"], 1);
    assert_eq!(discover_payload["routes_enqueued"], 1);

    let next_result = server.call_tool(6, "nasca_next", json!({}));
    let next_payload = assert_success_tool_result(&next_result);
    assert_eq!(next_payload["tasks"][0]["task_id"], "schema:RunSummary");
    assert!(
        next_payload["claim_id"]
            .as_str()
            .is_some_and(|claim_id| !claim_id.is_empty())
    );

    let report_result = server.call_tool(7, "nasca_report", json!({}));
    let report_payload = assert_success_tool_result(&report_result);
    assert_eq!(report_payload["route_coverage"]["pending"], 1);
    assert!(report_payload["evidence_mix"].is_object());

    // Malformed arguments become a structured tool error and the server stays up.
    let malformed = server.call_tool(8, "nasca_submit", json!({}));
    assert_error_tool_result(&malformed, "invalid_arguments");

    let wrong_type = server.call_tool(9, "nasca_next", json!({ "batch": "many" }));
    assert_error_tool_result(&wrong_type, "invalid_arguments");

    // nasca_check degrades cleanly for a missing vimanam binary and still
    // returns a successful structured result; nasca_probe is wired and reports
    // a structured probe_error when its plan is missing.
    let check = server.call_tool(10, "nasca_check", json!({}));
    let check_payload = assert_success_tool_result(&check);
    assert_eq!(check_payload["status"]["state"], "degraded");
    assert_eq!(check_payload["requeues_enqueued"], 0);
    assert!(
        check_payload["findings"]
            .as_array()
            .expect("findings")
            .is_empty()
    );
    let probe = server.call_tool(11, "nasca_probe", json!({}));
    let missing_plan = assert_error_tool_result(&probe, "probe_error");
    assert!(
        missing_plan["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("nasca.probe.toml")),
        "{missing_plan}"
    );

    // The server is still healthy after error calls.
    let report_again = server.call_tool(12, "nasca_report", json!({}));
    let report_again_payload = assert_success_tool_result(&report_again);
    assert_eq!(report_again_payload["route_coverage"]["pending"], 1);

    // Successful submit of the claimed schema over JSON-RPC dispatch.
    let schema_claim = next_payload["claim_id"]
        .as_str()
        .expect("schema claim id")
        .to_owned();
    let schema_fragment = json!({
        "kind": "schema",
        "task_id": "schema:RunSummary",
        "name": "RunSummary",
        "source_kind": "deterministic_static",
        "citation": {
            "file": "src/server.rs",
            "start_line": 5,
            "end_line": 5,
            "snippet": "pub struct RunSummary {"
        },
        "properties": {}
    });
    let submit_schema = server.call_tool(
        13,
        "nasca_submit",
        json!({ "claim_id": schema_claim, "fragment": schema_fragment }),
    );
    let schema_result = assert_success_tool_result(&submit_schema);
    assert_eq!(schema_result["task_id"], "schema:RunSummary");
    assert_eq!(schema_result["kept"], 1);
    assert_eq!(schema_result["dropped"], 0);

    // Claim and submit the route task over JSON-RPC.
    let route_next = server.call_tool(14, "nasca_next", json!({}));
    let route_next_payload = assert_success_tool_result(&route_next);
    assert_eq!(
        route_next_payload["tasks"][0]["task_id"],
        "route:GET /api/runs"
    );
    let route_claim = route_next_payload["claim_id"]
        .as_str()
        .expect("route claim id")
        .to_owned();
    let route_fragment = json!({
        "kind": "route",
        "task_id": "route:GET /api/runs",
        "method": "GET",
        "path": "/api/runs",
        "transport": "http",
        "operation_citation": {
            "file": "src/server.rs",
            "start_line": 12,
            "end_line": 12,
            "snippet": "        .route(\"/api/runs\", get(get_runs))"
        },
        "handler_citation": {
            "file": "src/server.rs",
            "start_line": 15,
            "end_line": 15,
            "snippet": "async fn get_runs() -> Json<RunSummary> {"
        },
        "parameters": [],
        "responses": {
            "200": {
                "content_type": "application/json",
                "schema_ref": "RunSummary",
                "headers": {},
                "citation": {
                    "file": "src/server.rs",
                    "start_line": 17,
                    "end_line": 17,
                    "snippet": "    Json(summary)"
                }
            }
        }
    });
    let submit_route = server.call_tool(
        15,
        "nasca_submit",
        json!({ "claim_id": route_claim, "fragment": route_fragment }),
    );
    let route_result = assert_success_tool_result(&submit_route);
    assert_eq!(route_result["task_id"], "route:GET /api/runs");
    assert_eq!(route_result["dropped"], 0);

    // Assemble with the default sidecar and with inline evidence.
    let assemble = server.call_tool(16, "nasca_assemble", json!({}));
    let assembled = assert_success_tool_result(&assemble);
    assert_eq!(assembled["routes"], 1);
    assert_eq!(assembled["schemas"], 1);
    assert!(assembled["yaml"].as_str().expect("yaml").contains("3.1.0"));
    assert!(repo.join("openapi.yaml").is_file());
    assert!(repo.join("evidence.json").is_file());

    let inline = server.call_tool(17, "nasca_assemble", json!({ "inline_evidence": true }));
    let inline_payload = assert_success_tool_result(&inline);
    let inline_yaml = inline_payload["yaml"].as_str().expect("inline yaml");
    assert!(inline_yaml.contains("x-evidence"), "{inline_yaml}");

    // Unknown tool names are protocol invalidParams, not tool errors.
    let unknown = server.request(
        18,
        "tools/call",
        json!({ "name": "nasca_unknown", "arguments": {} }),
    );
    assert_eq!(unknown["error"]["code"], json!(-32602), "{unknown}");

    // Live probe success path over NDJSON using a plan file in the repo and a
    // deterministic local HTTP server.
    let probe_server = LocalMcpProbeServer::start("{}");
    std::fs::write(
        repo.join("nasca.probe.toml"),
        format!(
            "base_url = \"{}\"\n[[steps]]\nname = \"get-runs\"\nmethod = \"GET\"\npath = \"/api/runs\"\n",
            probe_server.base_url
        ),
    )
    .expect("write probe plan");
    let probe_success = server.call_tool(19, "nasca_probe", json!({}));
    let probe_payload = assert_success_tool_result(&probe_success);
    assert_eq!(probe_payload["probe_run_id"], 1);
    assert_eq!(probe_payload["base_url"], probe_server.base_url.as_str());
    assert_eq!(probe_payload["steps"].as_array().expect("steps").len(), 1);
    assert_eq!(probe_payload["steps"][0]["name"], "get-runs");
    assert_eq!(probe_payload["steps"][0]["status"], 200);
    assert_eq!(probe_payload["confirmed"], 1);
    assert_eq!(probe_payload["mismatched"], 0);
    assert_eq!(probe_payload["updates_applied"], 1);
    assert_eq!(probe_payload["updates_skipped"], 0);
    assert_eq!(probe_payload["requeues_enqueued"], 0);
    assert_eq!(probe_server.finish(), 1);

    // Remote refusal is a structured tool error and the server survives.
    std::fs::write(
        repo.join("remote.probe.toml"),
        "base_url = \"http://example.com:8080\"\n[[steps]]\nname = \"get\"\nmethod = \"GET\"\npath = \"/\"\n",
    )
    .expect("write remote plan");
    let refused = server.call_tool(20, "nasca_probe", json!({ "config": "remote.probe.toml" }));
    let refusal = assert_error_tool_result(&refused, "probe_error");
    assert!(
        refusal["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("--allow-remote")),
        "{refusal}"
    );

    let report_after_probe = server.call_tool(21, "nasca_report", json!({}));
    let report_after_probe_payload = assert_success_tool_result(&report_after_probe);
    assert_eq!(report_after_probe_payload["probes"]["runs"], 1);
    assert_eq!(report_after_probe_payload["probes"]["finished"], 1);

    server.finish();
}

#[test]
fn stdio_server_advertises_and_serves_spec_repo_prompt() {
    let (_dir, repo) = axum_repo();
    let mut server = McpChild::spawn(&repo);

    let init = server.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "nasca-stdio-prompt-test", "version": "0.1.0" },
        }),
    );
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    assert!(
        init["result"]["capabilities"]["prompts"].is_object(),
        "prompts capability missing: {init}"
    );

    server.notify("notifications/initialized", json!({}));

    let listed = server.request(2, "prompts/list", json!({}));
    assert!(
        listed.get("error").is_none(),
        "prompts/list failed: {listed}"
    );
    let prompts = listed["result"]["prompts"]
        .as_array()
        .expect("prompts array");
    let prompt = prompts
        .iter()
        .find(|prompt| prompt["name"] == "nasca_spec_repo")
        .unwrap_or_else(|| panic!("nasca_spec_repo missing from prompts/list: {listed}"));
    assert!(
        prompt["description"]
            .as_str()
            .is_some_and(|description| !description.is_empty()),
        "prompt description missing: {prompt}"
    );
    let argument_names: Vec<&str> = prompt["arguments"]
        .as_array()
        .expect("prompt arguments")
        .iter()
        .map(|argument| argument["name"].as_str().expect("argument name"))
        .collect();
    assert!(
        argument_names.contains(&"include") && argument_names.contains(&"max_tasks"),
        "unexpected prompt arguments: {argument_names:?}"
    );
    for argument in prompt["arguments"].as_array().expect("prompt arguments") {
        assert_eq!(argument["required"], json!(false), "{argument}");
    }

    let got = server.request(
        3,
        "prompts/get",
        json!({ "name": "nasca_spec_repo", "arguments": {} }),
    );
    assert!(got.get("error").is_none(), "prompts/get failed: {got}");
    let messages = got["result"]["messages"]
        .as_array()
        .expect("prompt messages");
    assert!(!messages.is_empty(), "prompt returned no messages: {got}");
    assert_eq!(messages[0]["role"], json!("user"), "{got}");
    let text = messages[0]["content"]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("prompt message lacks text content: {got}"));
    for token in [
        "nasca_init",
        "nasca_discover",
        "nasca_next",
        "DraftFragment",
        "nasca_submit",
        "nasca_assemble",
        "nasca_register_route",
        "nasca_report",
        "Citation rules",
        "file:line",
        "16 lines",
        "verbatim",
        "Comments (// and #) are stripped",
        "Non-200 statuses",
        "implicit-OK marker",
        "inferred",
        "parent element",
        "source_kind",
        "OpenAPI YAML",
        "output-mode skill",
        "vimanam diff",
        "vimanam history",
        "not nasca MCP tools",
    ] {
        assert!(
            text.contains(token),
            "prompt text missing {token:?}: {text}"
        );
    }

    let with_args = server.request(
        4,
        "prompts/get",
        json!({
            "name": "nasca_spec_repo",
            "arguments": {
                "include": "src/api/**, src/routes/**",
                "max_tasks": "3",
            },
        }),
    );
    assert!(
        with_args.get("error").is_none(),
        "prompts/get with arguments failed: {with_args}"
    );
    let with_args_text = with_args["result"]["messages"][0]["content"]["text"]
        .as_str()
        .expect("argument prompt text");
    assert!(
        with_args_text.contains("src/api/**"),
        "include glob not reflected: {with_args_text}"
    );
    assert!(
        with_args_text.contains("src/routes/**"),
        "include glob not reflected: {with_args_text}"
    );
    assert!(
        with_args_text.contains("max_tasks: 3"),
        "max_tasks not reflected: {with_args_text}"
    );

    // Unknown prompt names and invalid arguments are protocol invalidParams errors.
    let unknown = server.request(5, "prompts/get", json!({ "name": "nasca_does_not_exist" }));
    assert_eq!(unknown["error"]["code"], json!(-32602), "{unknown}");
    assert!(
        unknown["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("prompt not found: nasca_does_not_exist")),
        "{unknown}"
    );

    let invalid_max = server.request(
        6,
        "prompts/get",
        json!({
            "name": "nasca_spec_repo",
            "arguments": { "max_tasks": "0" },
        }),
    );
    assert_eq!(invalid_max["error"]["code"], json!(-32602), "{invalid_max}");

    let non_string = server.request(
        7,
        "prompts/get",
        json!({
            "name": "nasca_spec_repo",
            "arguments": { "include": ["src/**"] },
        }),
    );
    assert_eq!(non_string["error"]["code"], json!(-32602), "{non_string}");

    // Brace-comma globs survive prompt argument forwarding intact.
    let brace = server.request(
        8,
        "prompts/get",
        json!({
            "name": "nasca_spec_repo",
            "arguments": { "include": "homeassistant/components/{api,history}/**" },
        }),
    );
    assert!(
        brace.get("error").is_none(),
        "brace glob prompt failed: {brace}"
    );
    let brace_text = brace["result"]["messages"][0]["content"]["text"]
        .as_str()
        .expect("brace prompt text");
    assert!(
        brace_text.contains("homeassistant/components/{api,history}/**"),
        "{brace_text}"
    );

    for (id, arguments) in [
        (9, json!({ "max_tasks": "-1" })),
        (10, json!({ "max_tasks": "abc" })),
        (11, json!({ "max_tasks": "18446744073709551616" })),
        (12, json!({ "include": " , " })),
        (13, json!({ "scope": "src" })),
    ] {
        let rejected = server.request(
            id,
            "prompts/get",
            json!({ "name": "nasca_spec_repo", "arguments": arguments }),
        );
        assert_eq!(
            rejected["error"]["code"],
            json!(-32602),
            "arguments {arguments} should fail: {rejected}"
        );
    }

    server.finish();
}

#[test]
fn stdio_server_registers_fallback_route_and_serves_tool_schemas() {
    let route_source = "pub struct Note {\n    pub id: String,\n}\n\npub fn register() {\n    let router = make();\n    router.route(\"/api/notes\", get(list_notes));\n}\n\nasync fn list_notes() -> Json<Vec<Note>> {\n    todo!()\n}\n";
    let (_dir, repo) = write_repo(&[("src/routes.rs", route_source)]);
    let mut server = McpChild::spawn(&repo);
    let init = server.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "nasca-stdio-test", "version": "0.1.0" },
        }),
    );
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    server.notify("notifications/initialized", json!({}));

    // Advertised schemas reflect runtime defaults and shapes.
    let listed = server.request(2, "tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().expect("tools");
    let next_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "nasca_next")
        .expect("nasca_next")["inputSchema"];
    assert_eq!(
        next_schema["properties"]["batch"]["default"],
        json!(1),
        "{next_schema}"
    );
    assert_eq!(
        next_schema["properties"]["batch"]["minimum"],
        json!(1),
        "{next_schema}"
    );
    let probe_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "nasca_probe")
        .expect("nasca_probe")["inputSchema"];
    assert_eq!(
        probe_schema["properties"]["config"]["default"],
        json!("nasca.probe.toml"),
        "{probe_schema}"
    );
    let submit_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "nasca_submit")
        .expect("nasca_submit")["inputSchema"];
    let one_of = submit_schema["properties"]["fragment"]["oneOf"]
        .as_array()
        .unwrap_or_else(|| panic!("fragment schema lacks oneOf: {submit_schema}"));
    assert!(one_of.iter().any(|entry| entry["type"] == "object"));
    assert!(one_of.iter().any(|entry| entry["type"] == "string"));

    let init_result = server.call_tool(3, "nasca_init", json!({}));
    let init_payload = assert_success_tool_result(&init_result);
    assert_eq!(init_payload["adapters"], json!([]));

    let register = server.call_tool(
        4,
        "nasca_register_route",
        json!({
            "method": "GET",
            "path": "/api/notes",
            "file": "src/routes.rs",
            "start_line": 7,
            "end_line": 7,
            "snippet": "    router.route(\"/api/notes\", get(list_notes));"
        }),
    );
    let registered = assert_success_tool_result(&register);
    assert_eq!(registered["task_id"], "route:GET /api/notes");
    assert_eq!(registered["discovery_source"], "agent_registered");

    // Escaping the configured root through nasca_init is rejected.
    let escape = server.call_tool(5, "nasca_init", json!({ "repo": "../escape" }));
    assert_error_tool_result(&escape, "invalid_arguments");

    server.finish();
}

#[cfg(unix)]
fn write_check_stub(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write stub");
    let mut permissions = fs::metadata(&path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("chmod stub");
    path
}

#[cfg(unix)]
#[test]
fn stdio_server_check_success_and_degraded_over_ndjson() {
    const SURFACE: &str = r##"{
      "schema_version": 2,
      "generator": { "name": "vimanam", "version": "2.7.0" },
      "file_sha256": "mcp-stub-sha",
      "contract": {
        "format": "openapi",
        "title": "Stub",
        "version": "1.0.0",
        "entities": [
          {
            "id": "op",
            "kind": "operation",
            "name": "/api/runs",
            "parent": null,
            "services": [],
            "native": { "format": "openapi", "method": "GET", "path": "/api/runs" },
            "attributes": { "summary": null, "description": null },
            "references": []
          },
          {
            "id": "type_unused",
            "kind": "type",
            "name": "Unused",
            "parent": null,
            "services": [],
            "native": { "format": "openapi", "pointer": "/types/Unused" },
            "attributes": { "type": "object" },
            "references": []
          }
        ]
      }
    }"##;
    let (_dir, repo) = write_repo(&[]);
    let stub_body = format!(
        r#"if [ "$1" = "--version" ]; then
  echo "vimanam 2.7.0"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  exit 0
fi
if [ "$1" = "surface" ]; then
  cat <<'JSON'
{SURFACE}
JSON
  exit 0
fi
exit 2"#
    );
    let stub = write_check_stub(&repo, "vimanam-ok", &stub_body);
    // A second copy reachable only as the bare name `vimanam` through the
    // server's PATH.
    let bin_dir = tempdir().expect("bin dir");
    write_check_stub(bin_dir.path(), "vimanam", &stub_body);
    let mut search_path = vec![bin_dir.path().to_path_buf()];
    search_path.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let search_path = std::env::join_paths(search_path).expect("join PATH");
    // NASCA_VIMANAM_BIN names a missing binary: naming it verbatim is allowed
    // (it is server-configured) and degrades cleanly.
    let missing_env_binary = repo.join("missing-vimanam");
    let mut server = McpChild::spawn_with(
        &repo,
        &[OsStr::new("--vimanam-bin"), stub.as_os_str()],
        &[
            ("PATH", search_path.as_os_str()),
            ("NASCA_VIMANAM_BIN", missing_env_binary.as_os_str()),
        ],
    );
    let init = server.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "nasca-stdio-check-test", "version": "0.1.0" },
        }),
    );
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    server.notify("notifications/initialized", json!({}));

    let workspace = server.call_tool(2, "nasca_init", json!({}));
    assert_success_tool_result(&workspace);

    let check = server.call_tool(
        3,
        "nasca_check",
        json!({ "vimanam": stub.to_string_lossy() }),
    );
    let payload = assert_success_tool_result(&check);
    assert_eq!(payload["status"]["state"], "ready");
    assert_eq!(payload["version"], "2.7.0");
    assert_eq!(payload["file_sha256"], "mcp-stub-sha");
    assert_eq!(payload["requeues_enqueued"], 2);
    assert_eq!(payload["findings"].as_array().expect("findings").len(), 2);
    assert!(repo.join("openapi.yaml").is_file());

    let report = server.call_tool(4, "nasca_report", json!({}));
    let report_payload = assert_success_tool_result(&report);
    assert_eq!(report_payload["hygiene"]["requeue_tasks"], 2);
    assert_eq!(report_payload["hygiene"]["pending"], 2);

    let missing = server.call_tool(
        5,
        "nasca_check",
        json!({ "vimanam": missing_env_binary.to_string_lossy() }),
    );
    let degraded = assert_success_tool_result(&missing);
    assert_eq!(degraded["status"]["state"], "degraded");
    assert_eq!(degraded["requeues_enqueued"], 0);

    // The --vimanam-bin default applies when the argument is omitted.
    let default_binary = server.call_tool(6, "nasca_check", json!({}));
    let payload = assert_success_tool_result(&default_binary);
    assert_eq!(payload["status"]["state"], "ready");

    // Exactly `vimanam` is accepted and resolved on the server's PATH.
    let bare = server.call_tool(7, "nasca_check", json!({ "vimanam": "vimanam" }));
    let payload = assert_success_tool_result(&bare);
    assert_eq!(payload["status"]["state"], "ready");
    assert_eq!(payload["version"], "2.7.0");

    // Anything else is refused, even a path to a working stub and even
    // programs that exist on PATH (interpreters and dispatchers such as
    // python3, sh and git would run repository-controlled code).
    let other_path = bin_dir.path().join("vimanam");
    for (id, value) in [
        (8, other_path.to_string_lossy().into_owned()),
        (9, "./vimanam-ok".to_owned()),
        (10, "vimanam-ok".to_owned()),
        (11, "not-a-real-vimanam-binary".to_owned()),
        (12, "python3".to_owned()),
        (13, "sh".to_owned()),
        (14, "git".to_owned()),
        (15, "env".to_owned()),
    ] {
        let refused = server.call_tool(id, "nasca_check", json!({ "vimanam": value }));
        assert_error_tool_result(&refused, "invalid_arguments");
    }

    // `spec` is confined to the configured repository root: absolute paths
    // and `..` traversal are refused; a relative path inside the root works.
    let outside = tempdir().expect("outside dir");
    fs::write(outside.path().join("openapi.yaml"), "openapi: 3.1.0\n").expect("write outside");
    let absolute_spec = outside.path().join("openapi.yaml");
    for (id, spec) in [
        (16, absolute_spec.to_string_lossy().into_owned()),
        (17, "/etc/openapi.yaml".to_owned()),
        (18, "../outside.yaml".to_owned()),
        (19, "sub/../../outside.yaml".to_owned()),
    ] {
        let refused = server.call_tool(id, "nasca_check", json!({ "spec": spec }));
        assert_error_tool_result(&refused, "invalid_arguments");
    }
    let relative = server.call_tool(20, "nasca_check", json!({ "spec": "openapi.yaml" }));
    let payload = assert_success_tool_result(&relative);
    assert_eq!(payload["status"]["state"], "ready");

    server.finish();
}

#[test]
fn stdio_server_gates_remote_probes_behind_server_flag() {
    let (_dir, repo) = write_repo(&[]);
    fs::write(
        repo.join("nasca.probe.toml"),
        "base_url = \"https://api.example.invalid\"\n\n[[steps]]\nname = \"runs\"\nmethod = \"GET\"\npath = \"/api/runs\"\n",
    )
    .expect("write remote plan");
    let initialize = json!({
        "protocolVersion": "2025-06-18",
        "capabilities": {},
        "clientInfo": { "name": "nasca-stdio-remote-gate-test", "version": "0.1.0" },
    });

    // Without --allow-remote-probes the tool arguments cannot unlock remote
    // hosts; the refusal happens before the plan is read or sent.
    let mut locked = McpChild::spawn(&repo);
    let init = locked.request(1, "initialize", initialize.clone());
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    locked.notify("notifications/initialized", json!({}));
    assert_success_tool_result(&locked.call_tool(2, "nasca_init", json!({})));
    let refused = locked.call_tool(
        3,
        "nasca_probe",
        json!({ "allow_remote": true, "confirm_remote": true }),
    );
    let error = assert_error_tool_result(&refused, "remote_not_permitted");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("--allow-remote-probes")),
        "{error}"
    );
    locked.finish();

    // With the server flag the arguments pass the gate and reach ordinary
    // plan handling (here: a missing plan), without needing a remote host.
    let mut open = McpChild::spawn_with(&repo, &[OsStr::new("--allow-remote-probes")], &[]);
    let init = open.request(1, "initialize", initialize);
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    open.notify("notifications/initialized", json!({}));
    let passed = open.call_tool(
        2,
        "nasca_probe",
        json!({
            "config": "missing.probe.toml",
            "allow_remote": true,
            "confirm_remote": true,
        }),
    );
    assert_error_tool_result(&passed, "probe_error");
    open.finish();
}

#[cfg(unix)]
#[test]
fn stdio_server_default_vimanam_ignores_relative_and_empty_path_entries() {
    // A `vimanam` or `git` planted in the server's working directory (the
    // repository, which an agent can write) must not run through an empty or
    // `.` PATH entry: bare names resolve only through absolute PATH entries.
    let (_dir, repo) = write_repo(&[]);
    let marker = repo.join("planted-vimanam-ran");
    write_check_stub(
        &repo,
        "vimanam",
        &format!(": > '{}'\nexit 0", marker.display()),
    );
    // The same holds for the `git` that `nasca_init` runs.
    let git_marker = repo.join("planted-git-ran");
    write_check_stub(
        &repo,
        "git",
        &format!(": > '{}'\nexit 0", git_marker.display()),
    );
    let empty_bin = tempdir().expect("empty bin dir");
    let search_path = format!(":.:{}", empty_bin.path().display());
    let mut server = McpChild::spawn_in(
        &repo,
        Some(&repo),
        &[],
        &[("PATH", OsStr::new(&search_path))],
    );
    let init = server.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "nasca-stdio-path-test", "version": "0.1.0" },
        }),
    );
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    server.notify("notifications/initialized", json!({}));
    assert_success_tool_result(&server.call_tool(2, "nasca_init", json!({})));
    for (id, arguments) in [(3, json!({})), (4, json!({ "vimanam": "vimanam" }))] {
        let check = server.call_tool(id, "nasca_check", arguments);
        let payload = assert_success_tool_result(&check);
        assert_eq!(payload["status"]["state"], "degraded", "{payload}");
    }
    assert!(!marker.exists(), "planted vimanam in the repository ran");
    assert!(!git_marker.exists(), "planted git in the repository ran");
    server.finish();
}
