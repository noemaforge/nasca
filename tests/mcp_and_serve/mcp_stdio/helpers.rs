//! End-to-end stdio protocol test for `nasca mcp --repo PATH`.
//!
//! Spawns the real binary with `CARGO_BIN_EXE_nasca` and speaks rmcp's stdio
//! framing: newline-delimited JSON-RPC 2.0, one JSON object per line, no
//! `Content-Length` headers. Every read is time-bounded and the child is
//! killed on failure so the test cannot hang.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub(super) use crate::harness::{BIN, git, git_available, write_repo};

pub(super) const RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const EXIT_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.8"
serde = { version = "1", features = ["derive"] }
"#;

pub(super) const AXUM_SOURCE: &str = r#"use axum::{Router, routing::get, Json};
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

pub(super) async fn get_runs() -> Json<RunSummary> {
    let summary = RunSummary { id: "run".to_owned(), seed: 7 };
    Json(summary)
}
"#;

pub(super) fn axum_repo() -> (tempfile::TempDir, PathBuf) {
    write_repo(&[("Cargo.toml", AXUM_CARGO), ("src/server.rs", AXUM_SOURCE)])
}

pub(super) fn git_commit(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

pub(super) struct McpChild {
    pub(super) child: Child,
    pub(super) stdin: Option<ChildStdin>,
    pub(super) rx: Receiver<String>,
    pub(super) stdout_reader: Option<JoinHandle<()>>,
    pub(super) stderr_reader: Option<JoinHandle<()>>,
    pub(super) stderr: Arc<Mutex<String>>,
    pub(super) finished: bool,
}

impl McpChild {
    pub(super) fn spawn(repo: &Path) -> Self {
        Self::spawn_with(repo, &[], &[])
    }

    /// Spawn `nasca mcp --repo REPO EXTRA_ARGS...` with extra environment.
    pub(super) fn spawn_with(repo: &Path, extra_args: &[&OsStr], envs: &[(&str, &OsStr)]) -> Self {
        Self::spawn_in(repo, None, extra_args, envs)
    }

    /// [`McpChild::spawn_with`] with an optional working directory.
    pub(super) fn spawn_in(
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

    pub(super) fn stderr_text(&self) -> String {
        self.stderr
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub(super) fn send(&mut self, message: &Value) {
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

    pub(super) fn recv_frame(&mut self) -> Value {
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

    pub(super) fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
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

    pub(super) fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }));
    }

    pub(super) fn call_tool(&mut self, id: u64, name: &str, arguments: Value) -> Value {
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

    pub(super) fn finish(mut self) {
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

pub(super) fn assert_success_tool_result(result: &Value) -> Value {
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

pub(super) fn assert_error_tool_result(result: &Value, expected_code: &str) -> Value {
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

pub(super) struct LocalMcpProbeServer {
    pub(super) base_url: String,
    pub(super) stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(super) handle: Option<JoinHandle<()>>,
    pub(super) hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl LocalMcpProbeServer {
    pub(super) fn start(body: &str) -> Self {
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

    pub(super) fn finish(mut self) -> usize {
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
